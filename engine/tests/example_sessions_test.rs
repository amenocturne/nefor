//! Unit tests for `libs.sessions` persistence + control-event
//! filtering, driven from Rust. Mirrors the `example_ncp_test.rs`
//! harness pattern: install a stub `nefor.*` surface, point
//! NEFOR_DATA_DIR at a tempdir, then exercise the module directly.

use std::path::PathBuf;
use std::sync::Mutex;

use mlua::{Function, Lua, Table, Value};

mod support;

use support::ScopedEnvVar;

fn example_dir() -> PathBuf {
    repo_root().join("examples/nefor-agent")
}

fn lua_dir() -> PathBuf {
    repo_root().join("lua")
}

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn session_factory_keeps_roots_identity_and_flush_state_separate() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(r#"
      local factory = require("libs.sessions")
      local invalid, err = factory.new { root = "" }
      assert(invalid == nil and err.code == "invalid_sessions_config" and type(err.message) == "string")
      local root = os.getenv("NEFOR_DATA_DIR")
      local settings = { root = root .. "/first" }
      local first = assert(factory.new(settings))
      settings.root = root .. "/second"
      local second = assert(factory.new(settings))
      assert(first._internals == nil and second._internals == nil)
      assert(first.init() and first.ready() and second.current_id() == nil and not second.ready())
      local second_id = assert(second.init())
      assert(first.current_path() == root .. "/first/" .. first.current_id() .. ".jsonl")
      assert(second.current_path() == root .. "/second/" .. second_id .. ".jsonl")

      local sent = {}
      nefor.engine.send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end
      local function deliver(actor, body)
        actor.receive_msg { origin = "engine", payload = nefor.json.encode({ from = "test", body = body }) }
      end
      deliver(first, { kind = "sessions.flush_request", request_id = "first" })
      assert(sent[#sent].kind == "sessions.flush_done" and sent[#sent].error.code == "persistence_failed")
      deliver(second, { kind = "chat.input.submit", text = "retained", submission_id = "second" })
      deliver(first, { kind = "sessions.new_request" })
      deliver(first, { kind = "engine.shutdown" })
      deliver(second, { kind = "sessions.flush_request", request_id = "second" })
      assert(sent[#sent].kind == "sessions.flush_done" and sent[#sent].request_id == "second")
      assert(sent[#sent].session_id == second_id and sent[#sent].error == nil)
      deliver(second, { kind = "engine.shutdown" })
    "#).exec().expect("scoped sessions");
}

#[test]
fn strict_resume_checks_frames_before_activation() {
    let scratch = tempfile::tempdir().unwrap();
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", scratch.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(include_str!(
        "../../tests/lua/sessions/startup_frame_admission_test.lua"
    ))
    .exec()
    .expect("strict session admission ordering");
}

#[test]
fn optional_writer_stamp_does_not_overrun_required_session_start() {
    let scratch = tempfile::tempdir().unwrap();
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", scratch.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(r#"
      local factory = require("libs.sessions")
      local root = os.getenv("NEFOR_DATA_DIR")
      local limit = 16 * 1024 * 1024
      local starts, preflights = {}, {}
      nefor.engine.check_frame = function(wire)
        local size = #wire + 1 -- NCP includes its newline in admission.
        preflights[#preflights+1] = size
        return size <= limit
      end
      nefor.engine.send = function(wire)
        assert(#wire + 1 <= limit, "required control exceeded frame limit")
        local body = nefor.json.decode(wire).body
        if body.kind == "sessions.session_start" then
          starts[#starts+1] = { size = #wire + 1, stamp = body.writer_opening_id,
            request_size = body.request_id and #body.request_id or 0 }
        end
      end
      local bare = assert(factory.new { root = root .. "/bare" })
      assert(bare.init() and bare.new("a"))
      local baseline = assert(starts[2])
      assert(baseline.request_size == 1 and baseline.stamp == nil and #preflights == 0)
      local opted = assert(factory.new { root = root .. "/opted", observe_flushed_tool_row = function() end })
      assert(opted.init() and starts[3].stamp == opted.writer_opening())
      assert(opted.new(string.rep("a", limit - baseline.size + 1)))
      assert(#starts == 4 and #preflights == 2)
      assert(preflights[2] > limit and starts[4].size == limit and starts[4].stamp == nil)
      assert(opted.ready() and opted.current_id())
    "#).exec().expect("required LF-inclusive session-start frame");
}

#[test]
fn session_writer_tool_confirmation_follows_real_flush_and_never_crosses_openings() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(r#"
      local factory = require("libs.sessions")
      local confirmations, actor = {}, nil
      local real_open = io.open
      local fail_flush, fail_append, fail_observer = false, false, false
      local intercepted_flush = false
      io.open = function(path, mode)
        local fh, err = real_open(path, mode)
        if not fh or mode ~= "a" then return fh, err end
        return {
          write = function(_, content)
            if fail_append and content:find("append-failed", 1, true) then return nil, "injected append failure" end
            return fh:write(content)
          end,
          flush = function()
            if fail_flush then intercepted_flush = true; return nil, "injected flush failure" end
            return fh:flush()
          end,
          close = function() return fh:close() end,
        }
      end
      actor = assert(factory.new { root = os.getenv("NEFOR_DATA_DIR") .. "/writer-proof",
        observe_flushed_tool_row = function(receipt)
          assert(receipt.opening_id == actor.writer_opening() and receipt.session_id == actor.current_id())
          assert(receipt.text == nil and receipt.result == nil)
          local f = assert(real_open(actor.current_path(), "rb"))
          local bytes = assert(f:read("*a")); assert(f:close())
          assert(bytes:find(receipt.event_id, 1, true), "receipt preceded file visibility")
          confirmations[#confirmations+1] = receipt
          if fail_observer then error("optional observer throws") end
        end })
      local id = assert(actor.init())
      local original = assert(actor.writer_opening())
      local function send(body, from, opts)
        opts = opts or {}
        actor.receive_msg { origin = opts.origin or "step", target = opts.target, historical = opts.historical,
          ts = "at", payload = nefor.json.encode({ type = "event", from = from or "conversation-manager", body = body }) }
      end
      local function fact(key, sequence, options)
        options = options or {}
        send({ kind = "conversation.fact.recorded", session_id = options.session or actor.current_id(),
          duplicate = options.duplicate or false, event = { kind = options.kind or "tool_result_recorded",
          event_id = key, sequence = sequence, allocation = "continuation", result = "private result" } }, options.from, options)
      end
      fact("buffered-result", 1)
      assert(#confirmations == 0)
      send({ kind = "chat.input.submit", text = "open", submission_id = "s" }, "fixture")
      assert(#confirmations == 1 and confirmations[1].event_id == "buffered-result")
      assert(confirmations[1].opening_id == original)
      fact("wrong-sender", 2, { from = "untrusted" })
      fact("wrong-session", 3, { session = "other" })
      fact("duplicate", 4, { duplicate = true })
      fact("historical", 5, { historical = true })
      assert(#confirmations == 1)
      fail_observer = true
      fact("matching-completion", 6, { kind = "message_completed" })
      fail_observer = false
      fact("still-working", 7)
      assert(#confirmations == 3 and confirmations[2].sequence == 6 and confirmations[3].sequence == 7)
      fail_append = true
      fact("append-failed", 8); fail_append = false
      assert(#confirmations == 3)
      assert(actor.new() and actor.writer_opening() ~= original)
      assert(actor.resume(id) == id)
      local reopened = assert(actor.writer_opening())
      assert(reopened ~= original)
      fact("later-opening-success", 9)
      assert(#confirmations == 4 and confirmations[4].opening_id == reopened)
      fail_flush = true
      fact("flush-failed", 10); fail_flush = false
      assert(intercepted_flush and #confirmations == 4)
      io.open = real_open
    "#).exec().expect("same-opening writer confirmation");
}

#[test]
fn empty_handoff_flush_requires_an_active_session_and_preserves_errors() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(r#"
      local sessions = require("libs.sessions")
      local protocol = require("nefor.session_protocol")
      local settings = { root = os.getenv("NEFOR_DATA_DIR") .. "/sessions", allow_empty_handoff = true }
      local recorder = assert(sessions.new(settings))
      local sent = {}
      nefor.engine.send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end
      local function flush(id, allow_empty_handoff, change)
        local entry = {
          origin = "step", target = "sessions",
          payload = nefor.json.encode { type = "event", from = "example-agent", body =
            protocol.flush_requested { request_id = id, allow_empty_handoff = allow_empty_handoff,
              session_id = change == "wrong-session" and "old" or recorder.current_id(),
              producer_id = change == "wrong-producer" and "old" or recorder.producer_id() } },
        }
        if change == "broadcast" then entry.target = nil end
        if change == "wrong-target" then entry.target = "other" end
        if change == "wire" then entry.origin = "plugin" end
        recorder.receive_msg(entry)
        local reply = sent[#sent]
        assert(reply.kind == protocol.flush_done.kind and reply.request_id == id)
        assert(reply.session_id == recorder.current_id())
        return reply.error
      end
      local function assert_missing(error)
        assert(error.code == "persistence_failed")
        assert(error.message == "No session transcript was opened for the request")
      end

      assert_missing(flush("no-active-session", true))
      for _, change in ipairs { "broadcast", "wrong-target", "wire", "wrong-session", "wrong-producer" } do
        recorder = assert(sessions.new(settings))
        assert(recorder.init())
        assert_missing(flush(change, true, change))
        assert(not nefor.fs.exists(recorder.current_path()))
      end
      recorder = assert(sessions.new(settings))
      assert(recorder.init())
      local path = recorder.current_path()
      assert(not nefor.fs.exists(path))
      local before = #sent
      assert(flush("handoff", true) == nil)
      assert(#sent == before + 1 and not nefor.fs.exists(path))
      assert_missing(flush("ordinary"))
      before = #sent
      assert_missing(flush("handoff-after-error", true))
      assert(#sent == before + 1 and not nefor.fs.exists(path))

      recorder = assert(sessions.new(settings))
      assert(recorder.init())
      recorder.handle_shutdown()
      assert_missing(flush("inactive-after-shutdown", true))
    "#).exec().expect("empty handoff flush");
}

#[test]
fn jsonl_keeps_control_and_provider_traffic() {
    // Control and provider traffic are durable whether or not a consumer folds it.
    let tempdir = tempfile::tempdir().expect("tempdir");
    // Point sessions.lua's data root at our tempdir.
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    // Initialise the sessions module (mints a session id, opens jsonl).
    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        "#,
    )
    .exec()
    .expect("sessions init");

    let session_id: String = lua
        .load(r#"return sessions.current_id()"#)
        .eval()
        .expect("current_id");
    assert!(!session_id.is_empty(), "minted session id");
    let session_path: String = lua
        .load(r#"return sessions.current_path()"#)
        .eval()
        .expect("current_path");
    assert!(!session_path.is_empty(), "current_path");

    // Drive the persistence hook directly via the module's `_persist_envelope`
    // test handle. The hook expects a log-entry table {ts, origin, payload}
    // with payload as the JSON wire string of an NCP envelope.
    lua.load(
        r#"
        local json = nefor.json
        local function entry(origin, body)
            return {
                ts      = "2026-05-04T00:00:00.000Z",
                origin  = origin,
                payload = json.encode({ type = "event", from = origin, body = body }),
            }
        end
        -- User submit opens the lazy session file.
        sessions_test._persist_envelope(entry("nefor-tui", { kind = "chat.input.submit", text = "hello" }))
        -- Session control event — must be DROPPED.
        sessions_test._persist_envelope(entry("engine", { kind = "sessions.resume_request", session_id = "x" }))
        sessions_test._persist_envelope(entry("engine", { kind = "sessions.session_end", session_id = "x" }))
        sessions_test._persist_envelope(entry("engine", { kind = "sessions.session_start", session_id = "y" }))
        sessions_test._persist_envelope(entry("engine", { kind = "sessions.resume_done", session_id = "y" }))
        -- Runtime permission authority and its presentation acknowledgement are
        -- session/process-local, never replay input.
        sessions_test._persist_envelope(entry("nefor-tui", { kind = "tool-gate.set_mode", mode = "yolo" }))
        sessions_test._persist_envelope(entry("tool-gate", { kind = "tool-gate.mode_changed", mode = "yolo" }))
        -- Another normal entry.
        sessions_test._persist_envelope(entry("ollama", { kind = "chat.message.append", role = "user", text = "hi" }))
        -- Only nonduplicate recorded conversation facts persist, regardless of sender.
        sessions_test._persist_envelope(entry("lead", { kind = "conversation.fact.append", fact = {} }))
        sessions_test._persist_envelope(entry("conversation-manager", { kind = "conversation.projection.delta", sequence = 1 }))
        -- Provider coordination and streaming are runtime-only. Even a
        -- history-shaped payload on one of these generic protocol events must
        -- never inflate the durable session or become resume input.
        sessions_test._persist_envelope(entry("conversation-manager", {
            kind = "conversation.provider.invoke", approval_policy = "Default",
            request_id = "req-1",
            messages = { { role = "user", content = string.rep("x", 65536) } },
        }))
        sessions_test._persist_envelope(entry("chatgpt", {
            kind = "conversation.provider.event.reported",
            request_id = "req-1",
            event = "output_text.delta",
            delta = string.rep("y", 65536),
        }))
        sessions_test._persist_envelope(entry("conversation-manager", {
            kind = "conversation.provider.event",
            request_id = "req-1",
            event = "completed",
        }))
        sessions_test._persist_envelope(entry("chat", {
            kind = "conversation.usage.query", request_id = "usage-1",
            usage_ids = { "chatgpt/subscription" },
        }))
        sessions_test._persist_envelope(entry("conversation-manager", {
            kind = "conversation.usage.snapshot", request_id = "usage-1", values = {},
        }))
        -- The provider-namespaced accounting contribution is the one durable
        -- usage event. Runtime query/subscription traffic above remains absent.
        sessions_test._persist_envelope(entry("openrouter", {
            kind = "openrouter.usage.cost_contribution.recorded",
            usage_id = "openrouter/session-total", contribution_id = "completion-1",
            amount = "0.125", currency = "USD",
        }))
        sessions_test._persist_envelope(entry("recording-fixture", { kind = "conversation.fact.recorded", duplicate = true, event = {} }))
        sessions_test._persist_envelope(entry("recording-fixture", { kind = "conversation.fact.recorded", event = { sequence = 1 } }))
        "#,
    )
    .exec()
    .expect("drive persistence");

    let body = std::fs::read_to_string(&session_path).expect("read jsonl");
    let mut lines = body
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
    assert_eq!(lines.next().unwrap()["_session"], true);
    let kinds: Vec<_> = lines
        .map(|row| {
            let payload: serde_json::Value =
                serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
            payload["body"]["kind"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(kinds.len(), 18, "{kinds:?}");
    assert_eq!(kinds[0], "chat.input.submit");
    assert_eq!(kinds[1], "sessions.resume_request");
    assert_eq!(kinds[5], "tool-gate.set_mode");
    assert_eq!(kinds[6], "tool-gate.mode_changed");
    assert!(kinds
        .iter()
        .any(|kind| kind.starts_with("conversation.provider.")));
    assert!(kinds
        .iter()
        .any(|kind| kind.starts_with("conversation.usage.")));
    assert_eq!(
        &kinds[kinds.len() - 2..],
        ["conversation.fact.recorded", "conversation.fact.recorded"]
    );
}

#[test]
fn inbound_outbound_cycle_lands_in_jsonl() {
    // Engine-side persistence is gone: libs.sessions is the sole
    // writer. Drive a realistic inbound→broadcast cycle through the
    // persistence hook and assert the jsonl mirrors what the broker
    // would feed it. The shape is the same `{ts, origin, target?,
    // payload}` row the engine used to write, so chat.lua's session
    // picker keeps working unchanged.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        "#,
    )
    .exec()
    .expect("sessions init");
    let session_path: String = lua
        .load(r#"return sessions.current_path()"#)
        .eval()
        .expect("current_path");

    // Whitespace, key order and escape spelling are part of the stored payload bytes.
    let noncanonical_payload = r#" { "body" : { "text" : "h\u0065llo", "role" : "user", "kind" : "chat.message.append" }, "type" : "event" } "#;
    lua.globals()
        .set("noncanonical_payload", noncanonical_payload)
        .unwrap();
    lua.load(
        r#"
        local json = nefor.json
        local function entry(origin, target, body)
            local payload = json.encode({ type = "event", body = body })
            local e = { ts = "2026-05-04T00:00:00.000Z", origin = origin, payload = payload }
            if target ~= nil then e.target = target end
            return e
        end
        sessions_test._persist_envelope(entry("nefor-tui", nil,
            { kind = "chat.input.submit", text = "hello" }))
        sessions.receive_msg {
            origin = "step", target = "nefor-tui", ts = "2026-05-04T00:00:00.001Z",
            payload = noncanonical_payload,
        }
        sessions_test._persist_envelope(entry("ollama", nil,
            { kind = "chat.stream.end", chat_id = "c1" }))
        local chat = require("nefor.chat_protocol")
        sessions_test._persist_envelope(entry("step", "nefor-tui", chat.error_appended {
            title = "Detached result undeliverable", message = "No recipient", non_terminal = true,
        }))
        sessions_test._persist_envelope(entry("step", "nefor-tui", chat.error_appended {
            title = "Provider unavailable", message = "No reply",
        }))
        "#,
    )
    .exec()
    .expect("drive persistence");

    let body = std::fs::read_to_string(&session_path).expect("read jsonl");
    let lines: Vec<&str> = body.lines().collect();
    // The detached-result notice is durable even though it is not shown on resume.
    assert_eq!(
        lines.len(),
        6,
        "expected header + 5 entries, got {}: {body}",
        lines.len()
    );
    let notice: serde_json::Value = serde_json::from_str(lines[4]).unwrap();
    assert_eq!(notice["target"], "nefor-tui");
    let raw: serde_json::Value = serde_json::from_str(notice["payload"].as_str().unwrap()).unwrap();
    assert_eq!(raw["body"]["non_terminal"], true);
    assert_eq!(raw["body"]["title"], "Detached result undeliverable");
    let error_row: serde_json::Value = serde_json::from_str(lines[5]).unwrap();
    let envelope: serde_json::Value =
        serde_json::from_str(error_row["payload"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["body"]["kind"], "chat.error.append");
    assert_eq!(envelope["body"]["title"], "Provider unavailable");
    // Header carries the marker.
    assert!(
        lines[0].contains("\"_session\":true"),
        "header missing: {}",
        lines[0]
    );
    // Entries carry the engine-shape fields: ts, origin, optional
    // target, payload.
    assert!(
        lines[1].contains("\"origin\":\"nefor-tui\"")
            && lines[1].contains("chat.input.submit")
            && !lines[1].contains("\"target\""),
        "inbound entry shape wrong: {}",
        lines[1]
    );
    let targeted_row: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(targeted_row["origin"], "step");
    assert_eq!(targeted_row["target"], "nefor-tui");
    assert_eq!(targeted_row["ts"], "2026-05-04T00:00:00.001Z");
    assert_eq!(
        targeted_row["payload"].as_str().unwrap().as_bytes(),
        noncanonical_payload.as_bytes()
    );
    assert!(
        lines[3].contains("\"origin\":\"ollama\"") && lines[3].contains("chat.stream.end"),
        "second inbound entry shape wrong: {}",
        lines[3]
    );
}

#[test]
fn resume_emits_lifecycle_markers_in_order() {
    // Phase 4.5 contract: `sessions.resume()` walks an explicit emit
    // sequence — `session_end`, `session_start`, `replay.start`,
    // (replayed entries), `replay.end`, `resume_done`. The synchronous
    // `on_resume_phase` hook registry is gone; pure-Lua actors observe
    // these phases by subscribing to the corresponding bus events
    // (`nefor.bus.on_event`). This test asserts the emit order on the
    // wire — that's the surface every consumer now reads against.
    //
    //   1. session_end emit.
    //   2. session_start emit.
    //   3. replay.start emit.
    //   4. (no replay file → no replayed entries here).
    //   5. replay.end emit.
    //   6. resume_done emit.
    //
    // We monkey-patch `nefor.engine.send` to capture every emission's
    // kind into a trace; the order assertion below is the contract.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let target_id = "11111111-2222-4333-8444-555555555555";
    std::fs::create_dir_all(tempdir.path().join("sessions")).expect("sessions dir");
    std::fs::write(
        tempdir
            .path()
            .join("sessions")
            .join(format!("{target_id}.jsonl")),
        "{\"_session\":true}\n",
    )
    .expect("target session");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    // Replace engine.send with a recorder that decodes the payload and
    // appends `emit:<kind>` to the trace.
    lua.load(
        r#"
        _trace = {}
        local json = nefor.json
        nefor.engine.send = function(payload, _target)
            local ok, decoded = pcall(json.decode, payload)
            if ok and type(decoded) == "table"
               and type(decoded.body) == "table"
               and type(decoded.body.kind) == "string" then
                _trace[#_trace + 1] = "emit:" .. decoded.body.kind
            end
        end
        "#,
    )
    .exec()
    .expect("install send recorder");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()

        -- Clear the trace so we only see what resume() does.
        _trace = {}

        -- Drive a resume to a fresh id (target file doesn't exist, so
        -- replay_jsonl is a no-op — exactly what we want for the order
        -- assertion).
        sessions.resume("11111111-2222-4333-8444-555555555555")
        "#,
    )
    .exec()
    .expect("drive resume");

    let trace: Table = lua.globals().get("_trace").expect("_trace");
    let len = trace.len().expect("len") as usize;
    let ordered: Vec<String> = (1..=len)
        .map(|i| trace.get::<String>(i).expect("trace entry"))
        .collect();
    let expected = vec![
        "emit:sessions.session_end",
        "emit:sessions.session_start",
        "emit:sessions.resume_loading",
        "emit:sessions.replay.start",
        "emit:sessions.replay.end",
        "emit:sessions.resume_done",
    ];
    assert_eq!(
        ordered.iter().map(String::as_str).collect::<Vec<_>>(),
        expected,
        "resume must emit lifecycle markers in this order; got {ordered:?}"
    );
}

#[test]
fn shutdown_prunes_truly_empty_session_preserves_session_with_any_envelope() {
    // Picker-clutter cleanup: a session that boots and quits without
    // any envelope being persisted has nothing worth keeping, so it's
    // deleted on shutdown. Startup-only traffic never creates the jsonl;
    // the file appears only once a real user submit lands.
    //
    //   (a) no user submit → no file.
    //   (b) at least one user submit → preserved.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    // (a) empty session.
    {
        let lua = Lua::new();
        install_stub_nefor(&lua).expect("install nefor stub");
        set_package_path(&lua).expect("set package.path");
        lua.load(
            r#"
            sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
            sessions_test = require("sessions.test")(sessions)
            sessions.init()
            "#,
        )
        .exec()
        .expect("drive init");
        let path: String = lua
            .load(r#"return sessions.current_path()"#)
            .eval()
            .expect("current_path");
        assert!(
            !std::path::Path::new(&path).exists(),
            "startup must not create a session file: {path}"
        );
        lua.load(r#"sessions_test._on_engine_shutdown(nil)"#)
            .exec()
            .expect("drive shutdown");
        assert!(
            !std::path::Path::new(&path).exists(),
            "truly empty session must be pruned on shutdown: {path}"
        );
    }

    // (b) session with at least one user submit.
    {
        let lua = Lua::new();
        install_stub_nefor(&lua).expect("install nefor stub");
        set_package_path(&lua).expect("set package.path");
        lua.load(
            r#"
            sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
            sessions_test = require("sessions.test")(sessions)
            sessions.init()
            local json = nefor.json
            sessions_test._persist_envelope({
                ts      = "2026-05-04T00:00:00.000Z",
                origin  = "nefor-tui",
                payload = json.encode({ type = "event", body = { kind = "chat.input.submit", text = "hello" } }),
            })
            "#,
        )
        .exec()
        .expect("drive activity");
        let path: String = lua
            .load(r#"return sessions.current_path()"#)
            .eval()
            .expect("current_path");
        lua.load(r#"sessions_test._on_engine_shutdown(nil)"#)
            .exec()
            .expect("drive shutdown");
        assert!(
            std::path::Path::new(&path).exists(),
            "session with a user submit must be preserved on shutdown: {path}"
        );
    }
}

#[test]
fn new_mints_fresh_session_and_prunes_empty_outgoing() {
    // `/new` regression: typing `/new` only cleared the transcript
    // visually; the on-disk session id stayed put so every subsequent
    // submit kept landing in the same jsonl. The picker therefore only
    // ever showed one growing entry, no matter how many `/new`s the
    // user typed. The fix is `sessions.new()` (driven by the
    // `sessions.new_request` bus event) — mints a fresh id, runs the
    // resume lifecycle (end → swap → start → resume_done), and prunes
    // the outgoing file when it had no submits. We assert (a) the id
    // changed, (b) neither the empty outgoing nor fresh idle session
    // leaves a file behind.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        "#,
    )
    .exec()
    .expect("sessions init");

    let boot_id: String = lua
        .load(r#"return sessions.current_id()"#)
        .eval()
        .expect("boot id");
    let boot_path: String = lua
        .load(r#"return sessions.current_path()"#)
        .eval()
        .expect("boot path");
    assert!(
        !std::path::Path::new(&boot_path).exists(),
        "boot session file should not exist before a submit"
    );

    // Drive `/new` via the bus listener entry point so the test
    // exercises the same path the chat surface hits.
    lua.load(r#"sessions_test._on_new_request(nil)"#)
        .exec()
        .expect("drive new_request");

    let new_id: String = lua
        .load(r#"return sessions.current_id()"#)
        .eval()
        .expect("new id");
    let new_path: String = lua
        .load(r#"return sessions.current_path()"#)
        .eval()
        .expect("new path");
    assert_ne!(boot_id, new_id, "/new must mint a fresh id");
    assert!(
        !std::path::Path::new(&new_path).exists(),
        "new idle session should not create a file before a submit"
    );
    assert!(
        !std::path::Path::new(&boot_path).exists(),
        "outgoing empty session file should be pruned by /new: {boot_path}"
    );
}

#[test]
fn resume_to_existing_session_appends_in_order() {
    // After `M.resume(target)` swaps to an existing file, subsequent
    // persisted envelopes must APPEND — not overwrite the header, not
    // duplicate the prior content. This test prepopulates a target file
    // with one submit, resumes into it, drives a second submit through
    // the persistence hook, and asserts the file ends with both
    // submits in the original order.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let target_id = "44444444-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("mkdir");
    let target_path = sessions_dir.join(format!("{target_id}.jsonl"));
    let preexisting = format!(
        concat!(
            r#"{{"_session":true,"session_id":"{id}","started_at":"2026-05-04T00:00:00.000Z"}}"#,
            "\n",
            r#"{{"ts":"2026-05-04T00:00:00.001Z","origin":"nefor-tui","payload":"{{\"type\":\"event\",\"body\":{{\"kind\":\"chat.input.submit\",\"text\":\"first\"}}}}"}}"#,
            "\n",
        ),
        id = target_id
    );
    std::fs::write(&target_path, &preexisting).expect("seed target file");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        "#,
    )
    .exec()
    .expect("init");

    // Resume into the seeded file.
    let resume_call = format!(r#"sessions.resume("{target_id}")"#);
    lua.load(&resume_call).exec().expect("resume");

    // Drive a second submit through the persistence hook. The active
    // file is now the target — write should append.
    lua.load(
        r#"
        local json = nefor.json
        sessions_test._persist_envelope({
            ts      = "2026-05-04T00:00:01.000Z",
            origin  = "nefor-tui",
            payload = json.encode({ type = "event", body = { kind = "chat.input.submit", text = "second" } }),
        })
        "#,
    )
    .exec()
    .expect("drive second submit");

    let body = std::fs::read_to_string(&target_path).expect("read target");
    let lines: Vec<&str> = body.lines().collect();
    // header + first + second.
    assert!(lines.len() >= 3, "expected ≥3 lines, got {body}");
    let last = lines[lines.len() - 1];
    let prior = lines[lines.len() - 2];
    // Payload is a JSON-encoded string, so the inner `"text":"X"` is
    // written as `\"text\":\"X\"` in the row's bytes. Match that.
    assert!(
        last.contains(r#"\"text\":\"second\""#),
        "last line must be the second submit: {last}"
    );
    assert!(
        prior.contains(r#"\"text\":\"first\""#),
        "second-to-last line must be the preexisting first submit \
         (resume must not corrupt the prior content): {prior}"
    );
}

#[test]
fn resume_to_self_replays_log_so_chat_repaints() {
    // Regression for: "/resume the active session leaves the chat blank."
    //
    // chat.lua's `/resume <id>` and picker handlers locally clear
    // `entries` BEFORE emitting `sessions.resume_request`, expecting the
    // imminent replay to repaint the transcript. The old contract had
    // `do_resume(current_id)` early-return as a no-op (protecting against
    // a duplicate resume_request tearing down state mid-turn). Result:
    // chat cleared, sessions did nothing, transcript stayed empty.
    //
    // The new contract: same-id resume cycles the full lifecycle —
    // session_end, session_start, replay.start, replay envelopes from
    // disk, replay.end, resume_done — so the chat's pre-cleared
    // transcript is rebuilt from the on-disk log. The "duplicate click"
    // case is covered by chat.lua already: each click clears entries and
    // each subsequent resume re-fills them; the final state matches the
    // log. Re-replay is idempotent at the chat-state level (entries are
    // rebuilt from `chat.message.append` envelopes either way).
    //
    // This test pins:
    //   1. the lifecycle markers fire in the standard order
    //   2. the on-disk persisted entry (a chat.input.submit) is replayed
    //      to its original target (broadcast, target=nil here).
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    // Recorder captures every emission's body.kind so we can assert the
    // lifecycle order AND the replayed-content kind.
    lua.load(
        r#"
        _trace = {}
        local json = nefor.json
        nefor.engine.send = function(payload, _target)
            local ok, decoded = pcall(json.decode, payload)
            if ok and type(decoded) == "table"
               and type(decoded.body) == "table"
               and type(decoded.body.kind) == "string" then
                _trace[#_trace + 1] = "emit:" .. decoded.body.kind
            end
        end
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()

        -- Persist one chat.input.submit so replay has something to
        -- re-emit. Use the test handle that drives persist_envelope
        -- directly with a step-origin entry.
        sessions_test._persist_envelope({
            ts      = "2026-05-04T00:00:01.000Z",
            origin  = "step",
            payload = json.encode({
                type = "event",
                from = "nefor-tui",
                body = { kind = "chat.input.submit", text = "hello" },
            }),
        })

        -- Clear the trace so we only see what resume() does.
        _trace = {}
        "#,
    )
    .exec()
    .expect("init + recorder + seed");

    let id: String = lua
        .load(r#"return sessions.current_id()"#)
        .eval()
        .expect("current_id");
    let resume_call = format!(r#"sessions.resume("{id}")"#);
    lua.load(&resume_call).exec().expect("resume to self");

    let trace: Table = lua.globals().get("_trace").expect("_trace");
    let len = trace.len().expect("len") as usize;
    let ordered: Vec<String> = (1..=len)
        .map(|i| trace.get::<String>(i).expect("trace entry"))
        .collect();
    let expected = vec![
        "emit:sessions.session_end",
        "emit:sessions.session_start",
        "emit:sessions.resume_loading",
        "emit:sessions.replay.start",
        // The replayed entry — chat.input.submit was the seeded payload.
        "emit:chat.input.submit",
        "emit:sessions.replay.end",
        "emit:sessions.resume_done",
    ];
    assert_eq!(
        ordered.iter().map(String::as_str).collect::<Vec<_>>(),
        expected,
        "same-session resume must cycle the full lifecycle and replay \
         persisted entries so chat.lua's pre-cleared transcript repaints; \
         got {ordered:?}"
    );
}

#[test]
fn failed_resume_retains_current_session() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions.init()
        _before_id = sessions.current_id()
        _before_path = sessions.current_path()
        _result = sessions.resume("55555555-2222-4333-8444-555555555555")
    "#,
    )
    .exec()
    .expect("failed resume");
    let unchanged: bool = lua.load("return _result == nil and sessions.current_id() == _before_id and sessions.current_path() == _before_path").eval().unwrap();
    assert!(
        unchanged,
        "failed activation must retain the current session"
    );
}

#[test]
fn init_with_resume_id_cold_starts_without_session_end() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let target_id = "66666666-2222-4333-8444-555555555555";
    std::fs::create_dir_all(tempdir.path().join("sessions")).expect("sessions dir");
    std::fs::write(
        tempdir
            .path()
            .join("sessions")
            .join(format!("{target_id}.jsonl")),
        "{\"_session\":true}\n",
    )
    .expect("target session");
    let script = format!(
        r#"
        _seen = {{}}
        local original_send = nefor.engine.send
        local json = nefor.json
        nefor.engine.send = function(payload, target)
            local ok, decoded = pcall(json.decode, payload)
            if ok and decoded and decoded.body and decoded.body.kind then
                table.insert(_seen, decoded.body.kind)
            end
            return original_send(payload, target)
        end
        sessions = assert(require("libs.sessions").new({{ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }}, true))
        sessions.init("{target_id}")
        "#
    );
    lua.load(&script).exec().expect("init resume");

    let new_id: String = lua
        .load(r#"return sessions.current_id()"#)
        .eval()
        .expect("current_id");
    assert_eq!(new_id, target_id, "init must swap to requested id");

    let saw_end: bool = lua
        .load(
            r#"
            for _, kind in ipairs(_seen) do
              if kind == "sessions.session_end" then return true end
            end
            return false
            "#,
        )
        .eval()
        .expect("seen");
    assert!(
        !saw_end,
        "cold-start --session must not emit session_end for a nil outgoing session"
    );
}

// `data_root_resolves_xdg_then_home_fallback` was deleted alongside the
// per-call Lua-side env-var resolver. sessions.lua now delegates to
// `nefor.fs.data_root()`, which snapshots the engine's resolved DataDir
// at install time — Rust-side `config::tests::data_*` already pins the
// CLI flag > NEFOR_DATA_DIR > XDG_DATA_HOME precedence the deleted test
// duplicated through the Lua layer.

#[test]
fn new_then_new_prunes_each_empty_predecessor() {
    // Repeated `/new` without typing must not leave a trail of empty
    // stubs. Each cycle prunes the prior file; the picker stays clean.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        sessions_test._on_new_request(nil)  -- /new #1
        sessions_test._on_new_request(nil)  -- /new #2
        sessions_test._on_new_request(nil)  -- /new #3
        "#,
    )
    .exec()
    .expect("triple-new");

    let sessions_dir = tempdir.path().join("sessions");
    let mut entries: Vec<_> = if sessions_dir.exists() {
        std::fs::read_dir(&sessions_dir)
            .expect("read sessions dir")
            .filter_map(|r| r.ok())
            .filter(|e| e.path().extension().map(|x| x == "jsonl").unwrap_or(false))
            .collect()
    } else {
        Vec::new()
    };
    entries.sort_by_key(|e| e.path());
    // No active file should exist yet: repeated `/new` without a submit
    // must not create startup-only stubs.
    assert_eq!(
        entries.len(),
        0,
        "expected no session files, got {}: {:?}",
        entries.len(),
        entries.iter().map(|e| e.path()).collect::<Vec<_>>(),
    );
}

#[test]
fn failed_new_preserves_current_identity_and_emits_correlated_failure() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local json = nefor.json
        _sent = {}
        nefor.engine.send = function(payload) table.insert(_sent, payload) end
        local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions.init()
        _sent = {}
        _original_id = sessions.current_id()
        nefor.fs.exists = function(_) return true end
        sessions.receive_msg({ payload = json.encode({ body = {
          kind = "sessions.new_request", request_id = "request-7",
        } }) })
        assert(sessions.current_id() == _original_id)
        "#,
    )
    .exec()
    .expect("failed new flow");

    let sent: Table = lua.globals().get("_sent").expect("sent events");
    let mut found = false;
    for value in sent.sequence_values::<String>() {
        let decoded: serde_json::Value = serde_json::from_str(&value.expect("payload")).unwrap();
        if decoded.pointer("/body/kind").and_then(|v| v.as_str())
            == Some("sessions.transition_failed")
        {
            assert_eq!(
                decoded.pointer("/body/request_id").and_then(|v| v.as_str()),
                Some("request-7")
            );
            assert!(decoded
                .pointer("/body/message")
                .and_then(|v| v.as_str())
                .is_some_and(|message| message.contains("already exists")));
            found = true;
        }
    }
    assert!(found, "missing correlated transition failure");
}

#[test]
fn new_after_submit_preserves_prior_session() {
    // Asymmetric prune: a session with at least one user submit must
    // SURVIVE `/new`. Otherwise the user's first session of the day
    // would vanish the moment they typed `/new`.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    lua.load(
        r#"
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        local json = nefor.json
        -- Real user submit in the boot session.
        sessions_test._persist_envelope({
            ts      = "2026-05-04T00:00:00.000Z",
            origin  = "nefor-tui",
            payload = json.encode({ type = "event", body = { kind = "chat.input.submit", text = "ship-it" } }),
        })
        _boot_path = sessions.current_path()
        sessions_test._on_new_request(nil)
        _new_path = sessions.current_path()
        "#,
    )
    .exec()
    .expect("submit + /new");

    let boot_path: String = lua.load(r#"return _boot_path"#).eval().expect("boot path");
    let new_path: String = lua.load(r#"return _new_path"#).eval().expect("new path");

    assert!(
        std::path::Path::new(&boot_path).exists(),
        "session with prior submit must survive /new: {boot_path}"
    );
    assert!(
        !std::path::Path::new(&new_path).exists(),
        "/new must not open a fresh file until the next submit: {new_path}"
    );
    assert_ne!(boot_path, new_path, "/new must mint a different id");
}

#[test]
fn replay_frames_resume_and_skips_persistence_inside() {
    // Phase 4: sessions emits `sessions.replay.start` / `replay.end`
    // around the replay loop, and persistence is suppressed inside the
    // window. Together these let pure-Lua actors process replays via
    // `nefor.bus.on_event` without re-recording derived emissions onto
    // disk (which would duplicate state on the next resume). The
    // live markers are persisted, independently from the imported rows.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    // Pre-seed a target session jsonl with one step-origin entry so
    // replay_jsonl has something to do. The header line carries the
    // `_session: true` marker the resolver expects.
    let target_id = "66666666-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("mkdir");
    let target_path = sessions_dir.join(format!("{target_id}.jsonl"));
    let preseed = format!(
        concat!(
            r#"{{"_session":true,"session_id":"{id}","started_at":"2026-05-04T00:00:00.000Z"}}"#,
            "\n",
            r#"{{"ts":"2026-05-04T00:00:00.001Z","origin":"step","payload":"{{\"type\":\"event\",\"from\":\"agentic-loop\",\"body\":{{\"kind\":\"chat.message.append\",\"role\":\"user\",\"text\":\"hi\"}}}}"}}"#,
            "\n",
        ),
        id = target_id
    );
    std::fs::write(&target_path, &preseed).expect("seed target");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    // Record every emission so we can assert ordering of the markers
    // around the replayed envelope.
    lua.load(
        r#"
        _emits = {}
        _rows = {}
        local json = nefor.json
        nefor.engine.send = function(payload, target)
            local ok, decoded = pcall(json.decode, payload)
            if ok and type(decoded) == "table"
               and type(decoded.body) == "table"
               and type(decoded.body.kind) == "string" then
                _emits[#_emits + 1] = decoded.body.kind
                _rows[#_rows + 1] = { origin = "step", payload = payload, target = target }
            end
        end
        sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions_test = require("sessions.test")(sessions)
        sessions.init()
        _emits = {}
        _rows = {}
        "#,
    )
    .exec()
    .expect("init");

    let resume_call = format!(r#"sessions.resume("{target_id}")"#);
    lua.load(&resume_call).exec().expect("resume");

    let trace: Table = lua.globals().get("_emits").expect("_emits");
    let len = trace.len().expect("len") as usize;
    let ordered: Vec<String> = (1..=len)
        .map(|i| trace.get::<String>(i).expect("entry"))
        .collect();
    let kinds: Vec<&str> = ordered.iter().map(String::as_str).collect();

    // Markers frame the replayed envelope. The replayed envelope
    // (chat.message.append) emerges between replay.start and replay.end.
    let start_idx = kinds
        .iter()
        .position(|k| *k == "sessions.replay.start")
        .expect("replay.start emitted");
    let end_idx = kinds
        .iter()
        .position(|k| *k == "sessions.replay.end")
        .expect("replay.end emitted");
    let replayed_idx = kinds
        .iter()
        .position(|k| *k == "chat.message.append")
        .expect("replayed envelope emerged");
    assert!(
        start_idx < replayed_idx && replayed_idx < end_idx,
        "replayed envelope must fall inside the replay window: {kinds:?}"
    );
    let resume_done_idx = kinds
        .iter()
        .position(|k| *k == "sessions.resume_done")
        .expect("resume_done emitted");
    assert!(
        end_idx < resume_done_idx,
        "replay.end must precede resume_done: {kinds:?}"
    );

    // Persistence skip: drive a derived emission through the persist
    // path while the recorder’s history state is held true (simulating a
    // pure-Lua actor reacting to a replayed envelope). The marker
    // arrives via receive_msg; toggle it explicitly here so the test
    // doesn't depend on the actor.lua runtime.
    lua.load(
        r#"
        local json = nefor.json
        local function entry(from, body)
            return { origin = "step", payload = json.encode({ type = "event", from = from, body = body }) }
        end
        for i, row in ipairs(_rows) do
            sessions.receive_msg(row)
            if _emits[i] == "sessions.replay.start" then
                sessions.receive_msg(entry("agentic-loop",
                    { kind = "chat.message.append", role = "system", text = "derived" }))
            end
        end
        -- A live emission after the window must be PERSISTED.
        sessions.receive_msg(entry("agentic-loop",
            { kind = "chat.message.append", role = "user", text = "live" }))
        "#,
    )
    .exec()
    .expect("drive persistence around window");

    let body = std::fs::read_to_string(&target_path).expect("read target");
    // The persisted file must carry the seed entry + the live entry,
    // but not the entry that was offered inside the import window.
    assert!(
        body.contains(r#"\"text\":\"hi\""#),
        "seed entry must remain: {body}"
    );
    assert!(
        body.contains(r#"\"text\":\"live\""#),
        "post-window live entry must be persisted: {body}"
    );
    assert!(
        !body.contains(r#"\"text\":\"derived\""#),
        "in-window derived entry must NOT be persisted: {body}"
    );
    assert!(
        body.contains("sessions.replay.start") && body.contains("sessions.replay.end"),
        "live replay markers must be persisted: {body}"
    );
}

#[test]
fn large_resume_replays_complete_burst_without_progress_workaround() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let target_id = "99999999-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("mkdir");
    let target_path = sessions_dir.join(format!("{target_id}.jsonl"));
    let mut preseed = format!(
        "{{\"_session\":true,\"session_id\":\"{target_id}\",\"started_at\":\"2026-05-04T00:00:00.000Z\"}}\n"
    );
    const ROWS: usize = 10_000;
    for index in 0..ROWS {
        let envelope = serde_json::json!({
            "type": "event",
            "from": "agentic-loop",
            "body": { "kind": "chat.stream.delta", "text": format!("row-{index}") }
        });
        let row = serde_json::json!({
            "ts": "2026-05-04T00:00:00.001Z",
            "origin": "step",
            "payload": envelope.to_string(),
        });
        preseed.push_str(&row.to_string());
        preseed.push('\n');
    }
    std::fs::write(&target_path, preseed).expect("seed large target");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    let script = format!(
        r#"
        local json = nefor.json
        _resume_done_replayed = nil
        nefor.engine.send = function(payload, _target)
            local decoded = json.decode(payload)
            if decoded.body.kind == "sessions.resume_done" then
                _resume_done_replayed = decoded.body.replayed
            end
        end
        sessions = assert(require("libs.sessions").new({{ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }}, true))
        sessions.init()
        sessions.resume("{target_id}")
        "#
    );
    let started = std::time::Instant::now();
    lua.load(&script).exec().expect("large resume");
    let elapsed = started.elapsed();
    let replayed: i64 = lua
        .load("return _resume_done_replayed")
        .eval()
        .expect("replayed");
    assert_eq!(replayed, ROWS as i64);
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "10k-row focused reproduction stalled for {elapsed:?}"
    );
}

#[test]
fn resume_skips_malformed_and_non_object_jsonl_rows() {
    // Session logs are append-only files; a truncated or manually edited row
    // should not abort resume. Only valid object rows with origin=="step" are
    // replayed and counted.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let target_id = "88888888-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("mkdir");
    let target_path = sessions_dir.join(format!("{target_id}.jsonl"));
    let preseed = format!(
        concat!(
            r#"{{"_session":true,"session_id":"{id}","started_at":"2026-05-04T00:00:00.000Z"}}"#,
            "\n",
            "42\n",
            "{{not-json\n",
            r#"{{"ts":"2026-05-04T00:00:00.001Z","origin":"step","payload":"{{\"type\":\"event\",\"from\":\"agentic-loop\",\"body\":{{\"kind\":\"chat.message.append\",\"role\":\"user\",\"text\":\"survived\"}}}}"}}"#,
            "\n",
        ),
        id = target_id
    );
    std::fs::write(&target_path, &preseed).expect("seed target");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let script = format!(
        r#"
        local json = nefor.json
        _seen = {{}}
        _resume_done_replayed = nil
        nefor.engine.send = function(payload, _target)
            local ok, decoded = pcall(json.decode, payload)
            if ok and type(decoded) == "table"
               and type(decoded.body) == "table"
               and type(decoded.body.kind) == "string" then
                _seen[#_seen + 1] = decoded.body.kind
                if decoded.body.kind == "sessions.resume_done" then
                  _resume_done_replayed = decoded.body.replayed
                end
            end
        end
        sessions = assert(require("libs.sessions").new({{ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }}, true))
        sessions.init()
        _seen = {{}}
        sessions.resume("{target_id}")
        "#
    );
    lua.load(&script).exec().expect("resume skips bad rows");

    let replayed: i64 = lua
        .load(r#"return _resume_done_replayed"#)
        .eval()
        .expect("replayed");
    assert_eq!(
        replayed, 1,
        "resume_done.replayed must count only the valid step row"
    );
    let seen: Table = lua.globals().get("_seen").expect("_seen");
    let len = seen.len().expect("len") as usize;
    let kinds: Vec<String> = (1..=len)
        .map(|i| seen.get::<String>(i).expect("kind"))
        .collect();
    assert!(
        kinds.iter().any(|k| k == "chat.message.append"),
        "valid row should still replay after malformed rows: {kinds:?}"
    );
}

#[test]
fn session_switch_cancels_stale_replay_before_new_window() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
    for id in [
        "66666666-2222-4333-8444-555555555555",
        "55555555-2222-4333-8444-555555555555",
    ] {
        std::fs::write(
            sessions_dir.join(format!("{id}.jsonl")),
            concat!(
                "{\"_session\":true}\n",
                "{\"origin\":\"step\",\"payload\":\"{\\\"type\\\":\\\"event\\\",\\\"body\\\":{\\\"kind\\\":\\\"chat.message.append\\\"}}\"}\n"
            ),
        )
        .expect("fixture");
    }

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        _deferred = {}
        _trace = {}
        nefor.engine.defer = function(callback) _deferred[#_deferred + 1] = callback end
        local json = nefor.json
        nefor.engine.send = function(payload, _target)
          local decoded = json.decode(payload)
          local kind = decoded.body.kind
          if kind == "sessions.replay.start" or kind == "sessions.replay.end" then
            _trace[#_trace + 1] = kind .. ":" .. tostring(decoded.body.session_id)
          end
        end
        local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions.init()
        sessions.resume("66666666-2222-4333-8444-555555555555")
        sessions.resume("55555555-2222-4333-8444-555555555555")
        while #_deferred > 0 do table.remove(_deferred, 1)() end
        "#,
    )
    .exec()
    .expect("switch replay");
    let trace: Vec<String> = lua
        .globals()
        .get::<Table>("_trace")
        .expect("trace")
        .sequence_values()
        .collect::<mlua::Result<_>>()
        .expect("trace values");
    assert_eq!(
        trace,
        vec![
            "sessions.replay.start:55555555-2222-4333-8444-555555555555",
            "sessions.replay.end:55555555-2222-4333-8444-555555555555",
        ],
        "an unstarted stale continuation emits no framing before the winning replay"
    );
}

#[test]
fn cooperative_resume_exposes_numeric_byte_progress_before_completion() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let session_id = "77777777-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
    let mut rows = String::from("{\"_session\":true}\n");
    for index in 0..2_000 {
        let text = "x".repeat(256);
        rows.push_str(&format!(
            "{{\"origin\":\"step\",\"payload\":\"{{\\\"type\\\":\\\"event\\\",\\\"body\\\":{{\\\"kind\\\":\\\"chat.stream.delta\\\",\\\"index\\\":{index},\\\"text\\\":\\\"{text}\\\"}}}}\"}}\n"
        ));
    }
    std::fs::write(sessions_dir.join(format!("{session_id}.jsonl")), rows)
        .expect("session fixture");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        _deferred = {}
        nefor.engine.defer = function(callback)
          _deferred[#_deferred + 1] = callback
        end
        _progress = nil
        _done = false
        local json = nefor.json
        nefor.engine.send = function(payload, _target)
          local decoded = json.decode(payload)
          if decoded.body.kind == "sessions.replay.progress" then
            _progress = decoded.body
          elseif decoded.body.kind == "sessions.resume_done" then
            _done = true
          end
        end
        local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions.init()
        sessions.resume("77777777-2222-4333-8444-555555555555")
        assert(_progress == nil and not _done)
        local first = table.remove(_deferred, 1)
        first()
        "#,
    )
    .exec()
    .expect("first cooperative replay turn");

    let (replayed, total, done): (i64, i64, bool) = lua
        .load("return _progress.replayed, _progress.total, _done")
        .eval()
        .expect("intermediate progress");
    assert!(
        replayed > 0 && replayed < total,
        "progress must be numeric and partial"
    );
    assert!(!done, "completion must not share the first replay turn");

    lua.load("while #_deferred > 0 do table.remove(_deferred, 1)() end")
        .exec()
        .expect("drain replay");
    let done: bool = lua.load("return _done").eval().expect("completion");
    assert!(done, "bounded continuations must eventually complete");
}

#[test]
fn resume_progress_is_monotonic_and_bounded() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let session_id = "11111111-2222-4333-8444-555555555555";
    let sessions_dir = tempdir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
    let mut rows = String::from("{\"_session\":true}\n");
    for i in 0..10_000 {
        rows.push_str(&format!(
            "{{\"origin\":\"step\",\"payload\":\"{{\\\"type\\\":\\\"event\\\",\\\"body\\\":{{\\\"kind\\\":\\\"chat.stream.delta\\\",\\\"text\\\":\\\"{i}\\\"}}}}\"}}\n"
        ));
    }
    std::fs::write(sessions_dir.join(format!("{session_id}.jsonl")), rows)
        .expect("session fixture");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        _progress = {}
        local json = nefor.json
        nefor.engine.send = function(payload, _target)
          local decoded = json.decode(payload)
          if decoded.body.kind == "sessions.replay.progress" then
            _progress[#_progress + 1] = decoded.body.replayed
          end
        end
        local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        sessions.init()
        _trace = {}
        sessions.resume("11111111-2222-4333-8444-555555555555")
        "#,
    )
    .exec()
    .expect("resume fixture");

    let progress: Table = lua.globals().get("_progress").expect("progress");
    let values: Vec<i64> = progress
        .sequence_values()
        .collect::<mlua::Result<_>>()
        .expect("values");
    assert!(!values.is_empty(), "large resumes should report progress");
    assert!(
        values.len() <= 100,
        "progress updates must stay bounded: {}",
        values.len()
    );
    assert!(
        values.windows(2).all(|pair| pair[0] < pair[1]),
        "progress must be strictly monotonic: {values:?}"
    );
}

#[test]
fn failed_resume_preserves_current_identity_and_writable_history() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
        local sessions_test = require("sessions.test")(sessions)
        sessions.init()
        local json = nefor.json
        local function submit(text)
          sessions_test._persist_envelope({
            origin = "nefor-tui",
            payload = json.encode({
              type = "event", from = "nefor-tui",
              body = { kind = "chat.input.submit", text = text },
            }),
          })
        end
        submit("before")
        _original_id = sessions.current_id()
        _original_path = sessions.current_path()
        nefor.fs.session_resume = function(_)
          return { ok = false, error = "fixture open failure" }
        end
        assert(sessions.resume("broken-session") == nil)
        assert(sessions.current_id() == _original_id)
        assert(sessions.current_path() == _original_path)
        submit("after")
        "#,
    )
    .exec()
    .expect("failed resume flow");

    let path: String = lua.globals().get("_original_path").expect("original path");
    let jsonl = std::fs::read_to_string(path).expect("active jsonl");
    assert!(
        jsonl.contains("before") && jsonl.contains("after"),
        "{jsonl}"
    );
}

// Process-global lock to serialise tests that mutate NEFOR_DATA_DIR.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn install_stub_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor::lua::bindings::install_json(lua, &nefor)?;

    // nefor.fs — real binding, with data_dir captured from the env var
    // set by the test. Tests mutate NEFOR_DATA_DIR before calling
    // install_stub_nefor; the binding snapshots that value at install
    // time, matching production semantics.
    let data_dir = std::env::var("NEFOR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/empty/nefor-test-data"));
    nefor::lua::bindings::install_fs(lua, &nefor, nefor::paths::DataDir::new(data_dir.clone()))?;

    // log.* — no-op
    let log_tbl = lua.create_table()?;
    let no_op: Function = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    log_tbl.set("info", no_op.clone())?;
    log_tbl.set("warn", no_op.clone())?;
    log_tbl.set("error", no_op.clone())?;
    log_tbl.set("debug", no_op)?;
    nefor.set("log", log_tbl)?;

    // bus.on_event — no-op (sessions.lua's resume_request listener fires
    // through here; this test doesn't need to drive it).
    let bus_tbl = lua.create_table()?;
    let on_event = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    bus_tbl.set("on_event", on_event)?;
    nefor.set("bus", bus_tbl)?;

    // events.on — no-op (handle_shutdown uses this).
    let events_tbl = lua.create_table()?;
    let events_on = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    events_tbl.set("on", events_on)?;
    nefor.set("events", events_tbl)?;

    // engine.{send, plugins, now}
    let engine_tbl = lua.create_table()?;
    let send_fn = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    engine_tbl.set("send", send_fn)?;
    let now_fn = lua.create_function(|_, _: ()| Ok("2026-05-04T00:00:00.000Z".to_owned()))?;
    engine_tbl.set("now", now_fn)?;
    let plugins_fn = lua.create_function(|lua, _: ()| {
        let arr: Table = lua.create_table()?;
        Ok(arr)
    })?;
    engine_tbl.set("plugins", plugins_fn)?;
    let defer_fn = lua.create_function(|_, callback: Function| callback.call::<()>(()))?;
    engine_tbl.set("defer", defer_fn)?;
    nefor.set("engine", engine_tbl)?;

    lua.globals().set("nefor", nefor)?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let example = example_dir();
    let example_str = example.display().to_string();
    let lua_root = lua_dir();
    let lua_root_str = lua_root.display().to_string();
    // `tests/lua/?.lua` makes the explicit test-only module
    // `require("sessions.test")` resolve to `tests/lua/sessions/test.lua`.
    // The file is not shipped with the runtime configuration.
    let tests_lua = repo_root().join("tests").join("lua");
    let tests_lua_str = tests_lua.display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example}/?.lua",
          "{example}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          "{tests_lua}/?.lua",
          "{tests_lua}/?/init.lua",
          package.path,
        }}, ";")
        "#,
        example = example_str,
        lua_root = lua_root_str,
        tests_lua = tests_lua_str,
    );
    lua.load(&script).exec()
}

#[test]
fn headless_persistence_preserves_advertisements_and_reports_flush_failure() {
    let tempdir = tempfile::tempdir().unwrap();
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(r#"
      local sessions = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
      sessions.init()
      local sent = {}
      nefor.engine.send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end
      local function deliver(body)
        sessions.receive_msg { origin = "engine", payload = nefor.json.encode({ from = "test", body = body }) }
      end
      deliver { kind = "chat.input.submit", text = "test", submission_id = "request-1" }
      local json = nefor.json
      local function advert(kind, target, request_id)
        local original = ([[ { "body" : { "kind": "%s", "request_id": "%s", "tools": ]] ..
          [[[ { "display": { "marker": "\u0074est" }, "name": "test" } ] }, "from": "test", "type": "event" } ]])
          :format(kind, request_id)
        return { origin = "step", target = target, ts = "2026-05-04T00:00:00.001Z", payload = original }
      end
      local entries = {
        advert("tools.advertise", nil, "advert-1"),
        advert("tool-gate.tools.advertise", "tool-gate", "advert-2"),
      }
      for _, entry in ipairs(entries) do
        sessions.receive_msg { origin = entry.origin, target = entry.target, ts = entry.ts, payload = entry.payload }
      end
      deliver { kind = "tool.register", tools = { { name = "test", display = { marker = "not-canonical" } } } }
      deliver { kind = "sessions.flush_request", request_id = "request-1" }
      assert(sent[#sent].kind == "sessions.flush_done" and sent[#sent].error == nil)
      local path, id = sessions.current_path(), sessions.current_id()
      local function read_log()
        local file = assert(io.open(path, "r"))
        local bytes = assert(file:read("*a"))
        file:close()
        return bytes
      end
      local stored = read_log()
      local lines = stored:gmatch("([^\n]+)\n")
      assert(json.decode(lines()).session_id == id)
      assert(json.decode(json.decode(lines()).payload).body.submission_id == "request-1")
      for _, entry in ipairs(entries) do
        local row = json.decode(assert(lines()))
        assert(row.origin == entry.origin and row.target == entry.target and row.ts == entry.ts)
        assert(row.payload == entry.payload, "append changed the original advertisement bytes")
      end
      assert(json.decode(json.decode(lines()).payload).body.kind == "tool.register")
      assert(json.decode(json.decode(lines()).payload).body.kind == "sessions.flush_request")
      assert(lines() == nil)

      sessions._internals.state.current_session_file:close()
      local resumed = assert(require("libs.sessions").new({ root = os.getenv("NEFOR_DATA_DIR") .. "/sessions" }, true))
      local replayed = {}
      nefor.engine.send = function(payload, target)
        replayed[#replayed + 1] = { payload = payload, target = target, body = json.decode(payload).body }
        resumed.receive_msg { origin = "step", target = target, payload = payload }
      end
      assert(resumed.init(id, "open-request", "opening-1") == id)
      assert(#replayed == 6)
      assert(replayed[1].body.kind == "sessions.session_start")
      assert(replayed[2].body.kind == "sessions.replay.start")
      for i, entry in ipairs(entries) do
        local frame = replayed[i + 2]
        assert(frame.payload == entry.payload and frame.target == entry.target)
      end
      assert(replayed[5].body.kind == "sessions.replay.end")
      local done = replayed[6].body
      assert(done.kind == "sessions.resume_done" and done.replayed == #entries)
      assert(done.session_id == id and done.request_id == "open-request" and done.resume_id == "opening-1")
      local after = read_log()
      assert(after:sub(1, #stored) == stored, "resume modified the prefix")
      local pos = 1
      for line in after:sub(#stored + 1):gmatch("([^\n]+)\n") do
              if pos == 3 then pos = 5 end
        assert(json.decode(line).payload == replayed[pos].payload, "resume wrote an imported row")
        pos = pos + 1
      end
      assert(pos == 7)
      nefor.engine.send = function(payload) sent[#sent + 1] = json.decode(payload).body end
      sessions = resumed
      local state = sessions._internals.state
      state.current_session_file:close()
      state.current_session_file = {
        write = function() return nil, "simulated disk full" end,
        flush = function() return nil, "simulated disk full" end,
        close = function() end,
      }
      deliver { kind = "tool.result", id = "test", result = "not durable" }
      assert(sent[#sent].kind == "sessions.persistence_failed")
      deliver { kind = "sessions.flush_request", request_id = "request-1" }
      assert(sent[#sent].kind == "sessions.flush_done")
      assert(sent[#sent].error.code == "persistence_failed")
    "#).exec().unwrap();
}

#[test]
fn replay_reader_faults_settle_and_release_continuations() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(include_str!(
        "../../tests/lua/sessions/replay_fault_test.lua"
    ))
    .exec()
    .expect("reader fault contract");
}

#[test]
fn owned_decode_preserves_complete_replay_and_canonical_reconstruction() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(include_str!(
        "../../tests/lua/sessions/replay_equivalence_test.lua"
    ))
    .exec()
    .expect("lossless replay equivalence");
}

#[test]
fn cooperative_replay_attributes_image_evidence_to_the_saved_producer() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load("package.searchers = { package.searchers[2] }; package.cpath = ''")
        .exec()
        .expect("file-only loader");
    lua.load(include_str!(
        "../../tests/lua/sessions/cooperative_image_provenance_test.lua"
    ))
    .exec()
    .expect("cooperative replay producer provenance");
}

#[test]
fn malformed_interchunk_start_does_not_partition_image_evidence() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(include_str!(
        "../../tests/lua/sessions/image_partition_test.lua"
    ))
    .exec()
    .expect("public image readback across ordinary inter-chunk traffic");
}

#[test]
fn seeded_image_readers_keep_prior_engine_producers_distinct() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    let root = lua_dir();
    let package: Table = lua.globals().get("package").expect("package");
    package
        .set("path", format!("{0}/?.lua;{0}/?/init.lua", root.display()))
        .expect("file paths");
    lua.load("package.searchers = { package.searchers[2] }; package.cpath = ''")
        .exec()
        .expect("file-only loader");
    lua.load(include_str!(
        "../../tests/lua/sessions/seeded_image_reader_test.lua"
    ))
    .exec()
    .expect("saved image evidence keeps producer provenance");
}

#[test]
fn adjacent_replay_consumers_keep_decode_equivalence_and_mutation_isolation() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(include_str!(
        "../../tests/lua/sessions/decode_ownership_test.lua"
    ))
    .exec()
    .expect("owned decode equivalence");
}

#[test]
fn chat_replay_failure_clears_loading_with_correlated_diagnostic() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("paths");
    lua.load(include_str!(
        "../../tests/lua/chat/session_replay_failure_test.lua"
    ))
    .exec()
    .expect("frontend failure contract");
}

#[tokio::test]
async fn fresh_engines_and_in_process_switches_end_only_their_own_openings() {
    use std::{collections::HashSet, process::Stdio, time::Duration};

    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    let sessions = data.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/sessions/resume_id_process.lua"),
    )
    .unwrap();
    let mut ids = HashSet::new();
    let record = |body: serde_json::Value| {
        serde_json::json!({"origin": "step", "payload": serde_json::json!({
            "type": "event", "from": "sessions", "body": body,
        }).to_string()})
        .to_string()
            + "\n"
    };
    let mut previous = "earlier-opening".to_owned();
    for _ in 0..4 {
        let witness = data.join("openings");
        std::fs::write(&witness, "").unwrap();
        let mut seeds = Vec::new();
        for id in ["first", "second"] {
            // A previous opening marker must not release this opening.
            let transcript = [
                serde_json::json!({"kind": "sessions.resume_done", "session_id": id, "resume_id": previous}),
                serde_json::json!({
                    "kind": "sessions.transition_failed", "operation": "resume", "session_id": id,
                    "request_id": if id == "first" { "boot" } else { "switch" },
                    "message": "saved opening failure must not be replayed",
                }),
                serde_json::json!({"kind": "sessions.replay.end", "session_id": id, "fixture_stale_frame": true}),
                serde_json::json!({
                    "kind": "sessions.replay.end", "session_id": id, "resume_id": previous,
                    "fixture_stale_frame": true,
                }),
                serde_json::json!({"kind": "tool-gate.set_mode", "id": "stale-mode", "mode": "yolo"}),
                serde_json::json!({"kind": "chat.input.submit", "text": "old turn", "submission_id": "old-turn"}),
                serde_json::json!({"kind": "tool.invoke", "id": "old-invoke", "name": "read_file"}),
            ].into_iter().map(&record).collect::<String>()
                + &record(serde_json::json!({"kind": "fixture.history"})).repeat(64)
                + &record(serde_json::json!({
                    "kind": "chat.tool.permission_request", "id": "historic", "tool": "read_file",
                }));
            let path = sessions.join(format!("{id}.jsonl"));
            std::fs::write(&path, &transcript).unwrap();
            seeds.push((path, transcript));
        }
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"))
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .env_clear()
                .env("HOME", scratch.path())
                .env("FIXTURE_LUA_ROOT", lua_dir())
                .env("NEFOR_LOG_STDERR", "1")
                .current_dir(scratch.path())
                .arg("--config")
                .arg(scratch.path())
                .arg("--data-dir")
                .arg(&data)
                .arg("run")
                .output(),
        )
        .await
        .expect("the resume fixture must terminate")
        .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for (path, seed) in seeds {
            let persisted = std::fs::read_to_string(path).unwrap();
            let tail = persisted
                .strip_prefix(&seed)
                .expect("resume rewrote saved bytes");
            assert!(!tail.is_empty(), "resume did not record its live traffic");
            for required in [
                "fixture_interchunk",
                "fixture_malformed_opening",
                "interchunk-action",
                "interchunk-flush",
            ] {
                assert!(
                    tail.contains(required),
                    "inter-chunk row not durable: {required}"
                );
            }
            for historical in [
                "old-turn",
                "old-invoke",
                "stale-mode",
                "saved opening failure",
                "fixture_stale_frame",
            ] {
                assert!(!tail.contains(historical), "copied saved row: {historical}");
            }
        }
        let witness = std::fs::read_to_string(witness).unwrap();
        let openings: Vec<_> = witness.lines().collect();
        assert_eq!(
            openings.len(),
            3,
            "{witness}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(openings[2], "complete");
        for &opening in &openings[..2] {
            assert!(
                ids.insert(opening.to_owned()),
                "reused opening id {opening}"
            );
            previous = opening.to_owned();
        }
    }
}

#[tokio::test]
async fn empty_handoff_requires_a_private_recorder_and_a_targeted_example_step() {
    for mode in [
        "stock-wire",
        "stock-example",
        "private-wire",
        "private-example",
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        std::fs::write(
            scratch.path().join("init.lua"),
            include_str!("../../tests/lua/sessions/handoff_flush_process.lua"),
        )
        .unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"))
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .env_clear()
                .env("HOME", scratch.path())
                .env("FIXTURE_LUA_ROOT", lua_dir())
                .env("FIXTURE_FLUSH_MODE", mode)
                .env("NEFOR_LOG_STDERR", "1")
                .current_dir(scratch.path())
                .arg("--config")
                .arg(scratch.path())
                .arg("--data-dir")
                .arg(&data)
                .arg("run")
                .output(),
        )
        .await
        .unwrap_or_else(|_| panic!("{mode} flush fixture did not terminate"))
        .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(data.join("flush-proof")).unwrap_or_else(|err| panic!(
                "{mode}: {err}: {}",
                String::from_utf8_lossy(&output.stderr)
            )),
            mode
        );
        assert!(std::fs::read_dir(data.join("sessions"))
            .unwrap()
            .next()
            .is_none());
    }
}

#[tokio::test]
async fn live_session_rows_match_the_broker_log_including_pre_submit_and_shutdown() {
    use std::{process::Stdio, time::Duration};

    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    std::fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/sessions/live_bus_process.lua"),
    )
    .unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"))
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", scratch.path())
            .env("FIXTURE_LUA_ROOT", lua_dir())
            .env("NEFOR_LOG_STDERR", "1")
            .current_dir(scratch.path())
            .arg("--config")
            .arg(scratch.path())
            .arg("--data-dir")
            .arg(&data)
            .arg("run")
            .output(),
    )
    .await
    .expect("the live log fixture must terminate")
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut files = std::fs::read_dir(data.join("sessions")).unwrap();
    let transcript = std::fs::read_to_string(files.next().unwrap().unwrap().path()).unwrap();
    assert!(files.next().is_none());
    let witness = std::fs::read_to_string(data.join("bus.jsonl")).unwrap();
    let decode = |line: &str| serde_json::from_str::<serde_json::Value>(line).unwrap();
    let mut lines = transcript.lines();
    assert_eq!(decode(lines.next().unwrap())["_session"], true);
    let rows = lines.map(decode).collect::<Vec<_>>();
    assert_eq!(rows, witness.lines().map(decode).collect::<Vec<_>>());
    assert_eq!(
        rows[0]["payload"],
        r#" { "type": "event", "from": "fixture", "body": { "kind": "fixture.earliest", "id": "pre-attach" } } "#
    );
    assert!(rows.iter().any(|row| row["origin"] == "step"
        && row["target"].is_null()
        && row["payload"] == r#" {  "body": { "id": "wire-1" }, "type": "event" } "#));
    assert!(rows.iter().any(|row| row["origin"] == "step"
        && row["target"] == "nefor-tui"
        && row["payload"] == r#" { "body" : { "kind": "chat.error.append", "non_terminal": true, "request_id": "detached" }, "type": "event", "from": "fixture" } "#));
    assert!(rows
        .iter()
        .all(|row| row["ts"].as_str().is_some_and(|ts| !ts.is_empty())));
    assert!(!rows.iter().any(|row| row["payload"] == "private ingress"));
    for required in [
        "opaque before submit",
        "opaque tail",
        "wire-nonframe",
        "sessions.session_end",
        "sessions.flush_done",
    ] {
        assert!(
            rows.iter()
                .any(|row| row["payload"].as_str().unwrap().contains(required)),
            "{required}"
        );
    }
    assert!(rows.iter().any(|row| {
        row["origin"] == "engine"
            && row["payload"]
                .as_str()
                .unwrap()
                .contains("engine.plugin_process_terminated")
    }));
}

#[tokio::test]
async fn provider_session_start_is_classified_on_live_dispatch_and_attachment() {
    use std::{process::Stdio, time::Duration};

    for attaching in ["0", "1"] {
        let scratch = tempfile::tempdir().unwrap();
        std::fs::write(
            scratch.path().join("init.lua"),
            include_str!("../../tests/lua/sessions/provider_lifecycle_process.lua"),
        )
        .unwrap();
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"))
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .env_clear()
                .env("HOME", scratch.path())
                .env("FIXTURE_LUA_ROOT", lua_dir())
                .env("FIXTURE_ATTACH", attaching)
                .env("NEFOR_LOG_STDERR", "1")
                .current_dir(scratch.path())
                .arg("--config")
                .arg(scratch.path())
                .arg("--data-dir")
                .arg(scratch.path().join("data"))
                .arg("run")
                .output(),
        )
        .await
        .expect("the provider fixture must terminate")
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.contains("fixture: matched start settled preparation"),
            "attaching={attaching}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn cooperative_image_evidence_reconstructs_manager_and_independent_lead() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    lua.load(format!(
        r#"package.path = "{0}/?.lua;{0}/?/init.lua"
        package.searchers = {{ package.searchers[2] }}
        package.cpath = ''"#,
        lua_dir().display(),
    ))
    .exec()
    .expect("file-only loader");
    lua.load(include_str!(
        "../../tests/lua/conversation-manager/image_producer_test.lua"
    ))
    .set_name("image_producer_test.lua")
    .call::<()>("composed")
    .expect("reconstruct both producers and keep live evidence independent");
}

async fn observe_session_file_actor(
    root: &std::path::Path,
    phase: &str,
    seed: Option<(&str, &[u8])>,
    fixture: &str,
    report: &str,
) -> serde_json::Value {
    use std::{fs, process::Stdio, time::Duration};
    let data = root.join("data");
    let config = root.join("config");
    let home = root.join("home");
    fs::create_dir(&config).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::write(config.join("init.lua"), fixture).unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"));
    command
        .env_clear()
        .env("HOME", &home)
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("FIXTURE_LUA_ROOT", lua_dir())
        .env("FIXTURE_PHASE", phase)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(root)
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(&data)
        .arg("run")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some((id, bytes)) = seed {
        command.env("FIXTURE_SESSION_ID", id);
        fs::write(data.join("sessions").join(format!("{id}.jsonl")), bytes).unwrap();
    }
    let output = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .unwrap_or_else(|_| panic!("{phase}: fixture timeout"))
        .unwrap();
    assert!(
        output.status.success(),
        "{phase}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&fs::read(data.join(report)).unwrap_or_else(|err| {
        panic!(
            "{phase}: {err}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    }))
    .unwrap()
}

#[tokio::test]
async fn provider_monetary_ledger_reopens_from_the_session_file_alone() {
    use serde_json::json;
    use std::fs;
    let fixture = include_str!("../../tests/lua/sessions/provider_ledger_process.lua");
    let report = "ledger-observed.json";
    let live_root = tempfile::tempdir().unwrap();
    let live = observe_session_file_actor(live_root.path(), "live", None, fixture, report).await;
    let id = live["session_id"].as_str().unwrap();
    let bytes = fs::read(
        live_root
            .path()
            .join("data/sessions")
            .join(format!("{id}.jsonl")),
    )
    .unwrap();
    live_root.close().unwrap(); // No first home, cache, sidecar, config copy or native process is left.
    let expected = json!({"kind":"monetary","amount":"1.175","currency":"USD"});
    assert_eq!(live["direct"], expected);
    assert_eq!(
        live["reported"],
        json!([{"usage_id":"meter/session-total","usage":expected}])
    );
    let mut query_ids = std::collections::BTreeSet::new();
    let live_query = live["query_id"].as_str().unwrap();
    assert!(query_ids.insert(live_query.to_owned()));
    // Cold import sees the old reply too; it cannot satisfy the new probe.
    assert!(String::from_utf8_lossy(&bytes)
        .lines()
        .any(|line| line.contains("conversation.usage.snapshot.reported")
            && line.contains(live_query)));
    let framed = tempfile::tempdir().unwrap();
    let cold = tempfile::tempdir().unwrap();
    let framed_ready = tempfile::tempdir().unwrap();
    for (phase, root) in [
        ("framed", &framed),
        ("cold", &cold),
        ("framed-ready", &framed_ready),
    ] {
        let actual =
            observe_session_file_actor(root.path(), phase, Some((id, &bytes)), fixture, report)
                .await;
        if phase != "cold" {
            assert_eq!(
                actual["projected_target"], 1,
                "{phase}: recorder selected the addressed row"
            );
        }
        if phase == "framed-ready" {
            assert_eq!(
                actual["received_target"], 1,
                "addressed replay entered the attached provider's callback"
            );
        }
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert!(query_ids.insert(actual["query_id"].as_str().unwrap().to_owned()));
        assert_eq!(
            actual["reported"], live["reported"],
            "{phase}: published ledger"
        );
        assert_eq!(
            actual["direct"], live["direct"],
            "{phase}: provider-owned ledger"
        );
        let after = fs::read(
            root.path()
                .join("data/sessions")
                .join(format!("{id}.jsonl")),
        )
        .unwrap();
        let tail = after
            .strip_prefix(bytes.as_slice())
            .expect("opening must preserve the saved prefix");
        assert!(
            !String::from_utf8_lossy(tail).contains("usage.cost_contribution.recorded"),
            "{phase}: historical contributions were emitted again"
        );
    }
}

#[tokio::test]
async fn gate_instruction_memory_reopens_without_old_instruction_files() {
    use std::fs;
    let fixture = include_str!("../../tests/lua/sessions/gate_instructions_process.lua");
    let live_root = tempfile::tempdir().unwrap();
    let git_root = live_root.path().canonicalize().unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&git_root)
        .status()
        .unwrap()
        .success());
    let instruction_file = git_root.join("AGENTS.md");
    fs::write(&instruction_file, "session-file witness instruction\n").unwrap();
    let report = "observed.json";
    let live = observe_session_file_actor(live_root.path(), "live", None, fixture, report).await;
    assert_eq!(
        live["native_calls"], 1,
        "positive control: live gate egress"
    );
    assert_eq!(live["notices"], 1, "positive control: actual live reminder");
    let reads = live["reads"].as_object().unwrap();
    assert_eq!(reads.len(), 1);
    assert!(reads
        .iter()
        .all(|(path, read)| path.ends_with("/AGENTS.md") && read == true));
    let reminders = live["reminders"].as_object().unwrap();
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[&format!("git_repo:{}", git_root.display())], true);
    let id = live["session_id"].as_str().unwrap();
    let bytes = fs::read(
        live_root
            .path()
            .join("data/sessions")
            .join(format!("{id}.jsonl")),
    )
    .unwrap();
    live_root.close().unwrap();
    assert!(!instruction_file.exists());
    let mut differences = Vec::new();
    for phase in ["framed", "cold", "retry"] {
        let root = tempfile::tempdir().unwrap();
        let actual =
            observe_session_file_actor(root.path(), phase, Some((id, &bytes)), fixture, report)
                .await;
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(
            actual["native_calls"],
            if phase == "retry" { 2 } else { 0 },
            "{phase}: only explicit live probes may reach the gate: {actual}"
        );
        assert_eq!(
            actual["notices"], 0,
            "{phase}: reconstruction must not emit a fresh reminder"
        );
        if phase != "framed" {
            assert_eq!(actual["checkpoints"]["wrong_completion"], true);
        }
        if phase == "retry" {
            let log =
                fs::read_to_string(root.path().join(format!("data/sessions/{id}.jsonl"))).unwrap();
            let new_path = root.path().canonicalize().unwrap().join("AGENTS.md");
            let mut retry_completed = false;
            let mut observed_reads = 0;
            for line in log.lines() {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                if row["origin"] != "step" {
                    continue;
                }
                let env: serde_json::Value =
                    serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
                let body = &env["body"];
                if env["from"] == "sessions"
                    && body["kind"] == "sessions.resume_done"
                    && body["request_id"] == "probe-retry"
                {
                    retry_completed = true;
                }
                if env["from"] == "tool-gate"
                    && body["kind"] == "tool.instruction.memory_recorded"
                    && body["path"] == new_path.to_str().unwrap()
                {
                    assert!(
                        retry_completed,
                        "failed opening recorded a new lead observation: {env}"
                    );
                    assert_eq!(body["observation"], "read");
                    observed_reads += 1;
                }
            }
            assert_eq!(
                observed_reads, 1,
                "same-session retry must restore recording authority"
            );
            for checkpoint in [
                "post_activation_failure",
                "failed_probe_unmarked",
                "retry_probe_marked",
                "wrong_failure",
                "same_id_acquisition_failure",
                "other_acquisition_failure",
            ] {
                assert_eq!(actual["checkpoints"][checkpoint], true, "{checkpoint}");
            }
        }
        for field in ["reads", "reminders"] {
            if actual[field] != live[field] {
                differences.push(format!(
                    "{phase}: {field}: expected {}, observed {}",
                    live[field], actual[field]
                ));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[tokio::test]
async fn configured_openrouter_session_total_reopens_from_the_session_file_alone() {
    use serde_json::{json, Value};
    use std::{fs, path::Path};

    fn disposable_config(root: &Path) {
        let config = root.join("example/config");
        fs::create_dir_all(&config).unwrap();
        fs::copy(
            example_dir().join("config/init.lua"),
            config.join("init.lua"),
        )
        .unwrap();
        fs::write(
            config.join("local.lua"),
            "return { provider = 'openrouter' }\n",
        )
        .unwrap();
    }

    fn events(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
        std::str::from_utf8(bytes)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["_session"] == true {
                    return None;
                }
                Some(serde_json::from_str(row["payload"].as_str().unwrap()).unwrap())
            })
    }

    let fixture = include_str!("../../tests/lua/sessions/openrouter_ledger_process.lua");
    let report = "openrouter-observed.json";
    let live_root = tempfile::tempdir().unwrap();
    disposable_config(live_root.path());
    let live = observe_session_file_actor(live_root.path(), "live", None, fixture, report).await;
    let id = live["session_id"].as_str().unwrap();
    let path = format!("data/sessions/{id}.jsonl");
    let bytes = fs::read(live_root.path().join(&path)).unwrap();
    let native =
        fs::read_to_string(live_root.path().join("data/completion-requests.jsonl")).unwrap();
    let native: Vec<Value> = native
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(native.len(), 1, "one real stdio completion request");
    assert_eq!(
        native[0]["body"]["request_additions"]["usage"]["include"],
        true
    );
    live_root.close().unwrap();

    let expected = json!([{"usage_id":"openrouter/session-total", "usage":{
        "kind":"monetary", "amount":"1.175", "currency":"USD"
    }}]);
    let cost_kind = "openrouter.usage.cost_contribution.recorded";
    assert_eq!(live["values"], expected);
    assert_eq!(
        events(&bytes)
            .filter(|env| env["from"] == "openrouter"
                && env["body"]["kind"] == "conversation.provider.event.reported"
                && env["body"]["event"] == "usage"
                && env["body"]["completion_id"] == "priced-completion")
            .count(),
        2,
        "both duplicate usage events traversed the completion path"
    );
    let charges: Vec<_> = events(&bytes)
        .filter(|env| env["body"]["kind"] == cost_kind)
        .collect();
    assert_eq!(
        charges.len(),
        1,
        "duplicate wire usage must not record a second charge"
    );
    assert_eq!(charges[0]["from"], "openrouter");
    assert_eq!(charges[0]["body"]["contribution_id"], "priced-completion");
    assert!(
        events(&bytes).any(|env| env["from"] == "conversation-manager"
            && env["body"]["kind"] == "conversation.usage.snapshot"
            && env["body"]["request_id"] == live["query_id"])
    );

    let mut ids = std::collections::BTreeSet::from([live["query_id"].as_str().unwrap().to_owned()]);
    for phase in ["framed", "cold"] {
        let root = tempfile::tempdir().unwrap();
        disposable_config(root.path());
        let actual =
            observe_session_file_actor(root.path(), phase, Some((id, &bytes)), fixture, report)
                .await;
        assert_eq!(actual["session_id"], id);
        assert!(ids.insert(actual["query_id"].as_str().unwrap().to_owned()));
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(actual["values"], expected, "{phase}: fresh public snapshot");
        assert!(
            !root.path().join("data/completion-requests.jsonl").exists(),
            "{phase}: restored invocation reached the stdio peer"
        );
        let after = fs::read(root.path().join(&path)).unwrap();
        let tail = after
            .strip_prefix(bytes.as_slice())
            .expect("opening preserves saved prefix");
        let mut new_snapshots = 0;
        for env in events(tail) {
            let body = &env["body"];
            assert_ne!(body["kind"], cost_kind, "{phase}: re-emitted charge: {env}");
            assert_ne!(
                body["kind"], "conversation.provider.event.reported",
                "{phase}: re-emitted generation: {env}"
            );
            if env["from"] == "conversation-manager"
                && body["kind"] == "conversation.usage.snapshot"
            {
                assert_eq!(
                    body["request_id"], actual["query_id"],
                    "{phase}: historical snapshot re-emitted"
                );
                new_snapshots += 1;
            }
        }
        assert_eq!(
            new_snapshots, 1,
            "{phase}: exactly one new public snapshot was flushed"
        );
    }
}
