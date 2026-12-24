//! Tool-output spill tests with a stubbed `nefor.*` API. The full output
//! remains available for follow-up reads while the bus carries a preview
//! and a path to the saved payload.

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
fn small_string_output_does_not_dump() {
    // Below the inline budget the wrapper must be a no-op. The whole
    // point of the threshold is to leave normal-size tool calls
    // untouched (no disk write, no summary swap).
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let should_dump: bool = lua
        .load(
            r#"
            local d = require("libs.tool.output-dump")
            return d.should_dump("small string")
            "#,
        )
        .eval()
        .expect("should_dump");
    assert!(!should_dump, "small string must not trigger dump");

    // Empty / nil also never dumps.
    let nil_dump: bool = lua
        .load(r#"return require("libs.tool.output-dump").should_dump(nil)"#)
        .eval()
        .expect("nil should_dump");
    assert!(!nil_dump, "nil output must not trigger dump");
}

#[test]
fn large_output_writes_full_contents_to_file_and_returns_summary() {
    // The load-bearing assertion: 50 KiB of output → file exists at
    // <NEFOR_DATA_DIR>/tool-results/<chat_id>/.tmp-XXXXXX/<call_id>.txt with the
    // EXACT original bytes; the returned summary names the path and
    // includes the "Output written to" + "use `grep` … to extract
    // more" framing that the model reads to decide its next move.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    // Build a 50 KiB payload from a repeating pattern that's distinct
    // enough we can grep for known offsets. 50 * 1024 / 5 = 10240
    // copies of "ABCDE\n" — close to 50 KiB exactly.
    let setup: Table = lua
        .load(
            r#"
            local d = require("libs.tool.output-dump")
            local payload = string.rep("ABCDE\n", 10240)
            local summary, path, err = d.dump("chat-1", "call-42", payload, { tool = "read_file" })
            return { summary = summary, path = path, err = err, payload_len = #payload }
            "#,
        )
        .eval()
        .expect("dump");

    let err: Option<String> = setup.get("err").expect("err");
    assert!(err.is_none(), "dump must not error: {err:?}");

    let summary: String = setup.get("summary").expect("summary");
    let path: String = setup.get("path").expect("path");
    let payload_len: i64 = setup.get("payload_len").expect("payload_len");

    // Path is under the configured data root.
    let expected_dir = tempdir.path().join("tool-results").join("chat-1");
    assert!(
        path.starts_with(&expected_dir.display().to_string()),
        "path under tool-results/<chat_id>/, got {path}"
    );
    assert!(
        path.ends_with("call-42.txt"),
        "leaf is <call_id>.txt: {path}"
    );

    // File exists with the original bytes verbatim — the model relies
    // on `grep <pattern> <path>` working over the SAME bytes the
    // tool produced; any rewrite (compression, JSON-wrapping,
    // prefix/suffix injection) would break that contract.
    assert!(
        std::path::Path::new(&path).exists(),
        "dump file missing: {path}"
    );
    let on_disk = std::fs::read_to_string(&path).expect("read dump file");
    assert_eq!(
        on_disk.len() as i64,
        payload_len,
        "dump file size must equal original payload size"
    );
    assert_eq!(
        on_disk,
        "ABCDE\n".repeat(10240),
        "dump file contents must match original payload byte-for-byte"
    );

    // The summary locates the full output and previews its first 4 KiB.
    assert!(
        summary.contains("Output written to"),
        "summary missing written-to header: {summary}"
    );
    assert!(
        summary.contains(&path),
        "summary must name the on-disk path: {summary}"
    );
    // First 4 KiB of "ABCDE\n" repeats start with "ABCDE" — preview is
    // contiguous so it must contain that prefix.
    assert!(
        summary.contains("ABCDE\nABCDE"),
        "summary must include preview prefix from payload"
    );
    assert!(
        summary.len() < 32 * 1024,
        "summary should fit comfortably under inline budget; got {} bytes",
        summary.len()
    );

    // Meta companion file lands next to the dump with the per-call
    // metadata for debugging.
    let meta_path = path.replace(".txt", ".meta.json");
    assert!(
        std::path::Path::new(&meta_path).exists(),
        "meta companion missing: {meta_path}"
    );
    let meta = std::fs::read_to_string(&meta_path).expect("read meta");
    assert!(
        meta.contains("read_file"),
        "meta should record the tool name: {meta}"
    );
}

#[test]
fn large_output_preview_stays_json_encodable_when_cutting_multibyte_text() {
    // Place multibyte text across the preview boundary: an invalid UTF-8
    // preview would reach the wire as bytes instead of text.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let result: Table = lua
        .load(
            r#"
            local d = require("libs.tool.output-dump")
            local payload = string.rep("A", d.PREVIEW_BYTES - 1)
              .. "€"
              .. string.rep("tail", 9000)
            local summary, path, err = d.dump("chat-utf8", "call-utf8", payload, { tool = "search_text" })
            local encoded = nefor.json.encode({ kind = "tool.result", output = summary })
            return { ok = encoded ~= nil, encoded = encoded, err = err, path = path }
            "#,
        )
        .eval()
        .expect("dump");

    let err: Option<String> = result.get("err").expect("err");
    assert!(err.is_none(), "dump must not error: {err:?}");

    let ok: bool = result.get("ok").expect("ok");
    let encoded: String = result.get("encoded").expect("encoded");
    assert!(ok, "summary must remain JSON-encodable: {encoded}");
    assert!(
        encoded.contains("Output written to"),
        "encoded summary should carry dump notice: {encoded}"
    );

    let path: String = result.get("path").expect("path");
    let on_disk = std::fs::read_to_string(&path).expect("read dump");
    assert!(
        on_disk.contains("€"),
        "dump file must preserve the original multibyte payload"
    );
}

#[test]
fn missing_chat_id_falls_back_to_unscoped_directory() {
    // chat_id is best-effort surface; the lib must not refuse to dump
    // when it's absent. Falling back to `_unscoped/` keeps the dump
    // path stable for results whose chat scoping isn't wired through
    // to the wrapper layer.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let path: String = lua
        .load(
            r#"
            local d = require("libs.tool.output-dump")
            local big = string.rep("X", 64 * 1024)
            local _, path, _ = d.dump(nil, "call-99", big, nil)
            return path
            "#,
        )
        .eval()
        .expect("dump nil chat_id");

    let unscoped_dir = tempdir.path().join("tool-results").join("_unscoped");
    assert!(
        path.starts_with(&unscoped_dir.display().to_string()),
        "missing chat_id must route under tool-results/_unscoped/: {path}"
    );
    assert!(
        std::path::Path::new(&path).exists(),
        "dump file missing: {path}"
    );
}

#[test]
fn table_output_is_json_encoded_for_disk_write() {
    // Tools may legitimately return table-shaped output. The dump path
    // has to handle both: stringify via json.encode for the size check
    // AND for the on-disk write so the model can grep a textual form.
    // The summary still names the file — model reads it the same way.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let setup: Table = lua
        .load(
            r#"
            local d = require("libs.tool.output-dump")
            -- Build a table whose JSON encoding exceeds the budget.
            local entries = {}
            for i = 1, 4000 do
                entries[i] = { idx = i, marker = "needle-" .. tostring(i) }
            end
            local _, path, _ = d.dump("chat-2", "call-77", entries, nil)
            return { path = path }
            "#,
        )
        .eval()
        .expect("dump table");

    let path: String = setup.get("path").expect("path");
    assert!(std::path::Path::new(&path).exists());
    let body = std::fs::read_to_string(&path).expect("read dump");
    // The body is JSON-encoded — assert it's valid JSON and contains
    // a known marker the test seeded.
    let json: serde_json::Value =
        serde_json::from_str(&body).expect("dumped body must be valid JSON");
    assert!(json.is_array(), "table dump should remain an array");
    assert!(
        body.contains("needle-1234"),
        "dumped JSON must preserve seeded markers"
    );
}

#[test]
fn tool_gate_wrapper_swaps_huge_tool_result_output_to_summary() {
    // The wrapper hook in examples/nefor-agent/tool-gate/init.lua: when an inbound
    // `tool.result` envelope carries an `output` past the budget, the
    // wrapper writes the full payload to disk and replaces
    // `body.output` with the summary string before republishing. The
    // model — which sees envelopes via the published bus traffic —
    // gets the small summary in its history. Smaller envelopes pass
    // through unchanged.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor_with_send_recorder(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");

    // Build the wrapper and hand it the gate's lines directly
    // with two envelopes: a large tool.result (must be swapped) and a
    // small tool.result (must pass through verbatim).
    lua.load(
        r#"
        local tools = require("libs.compositors.tools")
        local spec = tools.gate_spec("tool-gate", { "fake-binary" }, { instruction_cwd = ".", agentic_loop = require("libs.agentic-loop") })
        _from_plugin = function(envs) gate_writes(spec, envs) end

        local big = string.rep("PAYLOAD-LINE\n", 5000)  -- ~65 KiB
        _big_size = #big

        _from_plugin({
            { type = "event", from = "tool-gate",
              body = { kind = "tool.result", id = "call-big", output = big, name = "read_file" } },
            { type = "event", from = "tool-gate",
              body = { kind = "tool.result", id = "call-small", output = "ok", name = "read_file" } },
        })
        "#,
    )
    .exec()
    .expect("drive wrapper");

    let trace: Table = lua.globals().get("_send_trace").expect("trace");
    let len = trace.len().expect("len") as usize;
    let payloads: Vec<String> = (1..=len)
        .map(|i| trace.get::<String>(i).expect("entry"))
        .collect();
    assert_eq!(
        payloads.len(),
        2,
        "expected 2 publishes, got {}: {payloads:?}",
        payloads.len()
    );

    // Small one (call-small) is verbatim — output stays "ok".
    let small = payloads
        .iter()
        .find(|p| p.contains("\"id\":\"call-small\""))
        .expect("small payload missing");
    assert!(
        small.contains("\"output\":\"ok\""),
        "small output must pass through verbatim: {small}"
    );

    // Big one (call-big) — output replaced with the summary.
    let big = payloads
        .iter()
        .find(|p| p.contains("\"id\":\"call-big\""))
        .expect("big payload missing");
    assert!(
        big.contains("Output written to"),
        "big payload must carry summary header: {big}"
    );
    let big_size: i64 = lua.load(r#"return _big_size"#).eval().expect("big size");
    assert!(
        (big.len() as i64) < big_size / 2,
        "published envelope must be much smaller than original ({} bytes vs {} bytes)",
        big.len(),
        big_size
    );

    let scope_dir = tempdir.path().join("tool-results").join("_unscoped");
    let published: serde_json::Value = serde_json::from_str(big).expect("parse published result");
    let dump_path = std::path::Path::new(published["body"]["output_path"].as_str().expect("path"));
    assert!(dump_path.starts_with(scope_dir));
    assert!(dump_path.ends_with("call-big.txt"));
    assert!(dump_path.exists(), "dump file missing at {dump_path:?}");
    let on_disk = std::fs::read_to_string(dump_path).expect("read dump");
    assert_eq!(
        on_disk,
        "PAYLOAD-LINE\n".repeat(5000),
        "dump file must contain the full original payload"
    );
}

#[test]
fn discover_subfolders_lists_instruction_files_without_contents() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let root = tempdir.path().join("proj");
    let nested = root.join("docs");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(root.join("AGENTS.md"), "ROOT-RULES\n").expect("write agents");
    std::fs::write(nested.join("CLAUDE.md"), "DOC-RULES\n").expect("write claude");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let out: String = lua
        .load(format!(
            r#"
            local d = require("libs.instruction-files").new()
            local result = d.discover("{root}", {{ scope = "subfolders" }})
            return require("nefor.instruction_display").format_discovery(result)
            "#,
            root = root.display(),
        ))
        .eval()
        .expect("discover");

    assert!(out.contains("status: all files shown"), "bad output: {out}");
    assert!(out.contains("AGENTS.md"), "missing AGENTS.md: {out}");
    assert!(out.contains("docs/CLAUDE.md"), "missing CLAUDE.md: {out}");
    assert!(
        !out.contains("ROOT-RULES") && !out.contains("DOC-RULES"),
        "discovery must not include file contents: {out}"
    );
}

#[test]
fn instruction_files_lib_can_be_used_directly_without_tool_gate() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let root = tempdir.path().join("proj");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("AGENTS.md"), "ROOT-RULES\n").expect("write agents");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let out: String = lua
        .load(format!(
            r#"
            local instructions = require("libs.instruction-files")
            local state = instructions.new()
            local result = state.discover("{root}", {{ scope = "subfolders" }})
            return require("nefor.instruction_display").format_discovery(result)
            "#,
            root = root.display(),
        ))
        .eval()
        .expect("discover");

    assert!(out.contains("status: all files shown"), "bad output: {out}");
    assert!(out.contains("AGENTS.md"), "missing AGENTS.md: {out}");
    assert!(
        !out.contains("ROOT-RULES"),
        "generic discovery must not include file contents: {out}"
    );
}

#[test]
fn discover_auto_uses_git_repo_scope_when_available() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let root = tempdir.path().join("repo");
    let nested = root.join("packages").join("api");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(root.join("AGENTS.md"), "ROOT\n").expect("write root");
    std::fs::write(nested.join("CLAUDE.md"), "API\n").expect("write nested");

    let git_ok = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .arg("init")
        .output()
        .is_ok_and(|o| o.status.success());
    if !git_ok {
        return;
    }

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let result: Table = lua
        .load(format!(
            r#"
            local d = require("libs.instruction-files").new()
            return d.discover("{nested}", {{ scope = "auto" }})
            "#,
            nested = nested.display(),
        ))
        .eval()
        .expect("discover");

    let resolved_scope: String = result.get("resolved_scope").expect("scope");
    let found_root: String = result.get("root").expect("root");
    let files: Table = result.get("files").expect("files");
    assert_eq!(resolved_scope, "git_repo");
    assert!(
        found_root == root.display().to_string()
            || found_root == format!("/private{}", root.display()),
        "git root should resolve to the temp repo; got {found_root}"
    );
    assert_eq!(files.len().expect("len"), 2);
}

#[test]
fn reminder_uses_declared_context_and_dedupes_by_scope() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let dir = tempdir.path().join("proj");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("AGENTS.md"), "PROJECT-RULES\n").expect("write");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let result: Table = lua
        .load(format!(
            r#"
            local d = require("libs.instruction-files").new()
            local chat_emitter = require("libs.chat-emitter")
            d.record_tool_contexts_from_advertise({{
              tools = {{
                {{ name = "read_file",
                   context = {{ folders = {{ {{ from = "file_path", arg = "path" }} }} }} }}
              }}
            }})
            local emitted = {{}}
            local emitter = chat_emitter.instruction({{
              session_id = "session-1", run_id = "lead-run", run_scope = "r1",
              actor_id = "lead.run-tool", capability_id = "r1/cap-1", principal = "lead",
            }}, function(body) emitted[#emitted + 1] = body end)
            local n1 = d.emit_reminders_for_tool_call("read_file",
              {{ path = "{p1}" }}, emitter)
            local n2 = d.emit_reminders_for_tool_call("read_file",
              {{ path = "{p2}" }}, emitter)
            return {{ n1 = n1, n2 = n2, emitted = emitted }}
            "#,
            p1 = dir.join("a.txt").display(),
            p2 = dir.join("b.txt").display(),
        ))
        .eval()
        .expect("remind");

    let n1: i64 = result.get("n1").expect("n1");
    let n2: i64 = result.get("n2").expect("n2");
    let emitted: Table = result.get("emitted").expect("emitted");
    assert_eq!(n1, 1, "first touch should emit one reminder");
    assert_eq!(n2, 0, "second touch in same scope should be silent");
    assert_eq!(emitted.len().expect("len"), 1);
    let first: Table = emitted.get(1).expect("first");
    let text: String = first.get("text").expect("text");
    assert!(text.contains("Local instruction files available"), "{text}");
    assert!(text.contains("AGENTS.md"), "{text}");
    assert!(
        !text.contains("PROJECT-RULES"),
        "reminder must not load instruction contents: {text}"
    );
}

#[test]
fn reminder_is_silent_for_empty_results_and_does_not_mark_scope() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let dir = tempdir.path().join("proj");
    std::fs::create_dir_all(&dir).expect("mkdir");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let result: Table = lua
        .load(format!(
            r#"
            local d = require("libs.instruction-files").new()
            local chat_emitter = require("libs.chat-emitter")
            d.record_tool_contexts_from_advertise({{
              tools = {{
                {{ name = "list_dir",
                   context = {{ folders = {{ {{ from = "directory", arg = "path" }} }} }} }}
              }}
            }})
            local emitted = {{}}
            local emitter = chat_emitter.instruction({{
              session_id = "session-1", run_id = "lead-run", run_scope = "r1",
              actor_id = "lead.run-tool", capability_id = "r1/cap-1", principal = "lead",
            }}, function(body) emitted[#emitted + 1] = body end)
            local n1 = d.emit_reminders_for_tool_call("list_dir",
              {{ path = "{dir}" }}, emitter)
            local f = io.open("{dir}/AGENTS.md", "w")
            f:write("rules later\n")
            f:close()
            local n2 = d.emit_reminders_for_tool_call("list_dir",
              {{ path = "{dir}" }}, emitter)
            return {{ n1 = n1, n2 = n2, total = #emitted }}
            "#,
            dir = dir.display(),
        ))
        .eval()
        .expect("empty reminder");

    let n1: i64 = result.get("n1").expect("n1");
    let n2: i64 = result.get("n2").expect("n2");
    let total: i64 = result.get("total").expect("total");
    assert_eq!(n1, 0, "empty discovery should emit no reminder");
    assert_eq!(n2, 1, "empty discovery must not mark the scope as reminded");
    assert_eq!(total, 1);
}

#[test]
fn ordinary_read_file_marks_instruction_file_as_read() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tempdir = tempfile::tempdir().expect("tempdir");
    let dir = tempdir.path().join("proj");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let agents = dir.join("AGENTS.md");
    std::fs::write(&agents, "PROJECT-RULES\n").expect("write");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let status: String = lua
        .load(format!(
            r#"
            local d = require("libs.instruction-files").new()
            d.mark_read_for_tool_call("lead:session-1", "read_file", {{ path = "{agents}" }})
            local result = d.discover("{dir}", {{ scope = "subfolders", principal = "lead:session-1" }})
            return result.files[1].status
            "#,
            agents = agents.display(),
            dir = dir.display(),
        ))
        .eval()
        .expect("read status");

    assert_eq!(status, "read");
}

#[test]
fn gate_reports_invalid_advertised_display_and_forwards_valid_variant() {
    let lua = Lua::new();
    install_stub_nefor_with_send_and_deliver_recorders(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local tools = require("libs.compositors.tools")
        local gate = assert(tools.gate_spec("tool-gate", { "fake" }, { instruction_cwd = "." }))
        local generic = require("nefor.tool_display").generic
        local function advertise(key)
          local display = generic("Echo")
          display.variant = { select = { source = "args", path = "text" }, cases = { [key] = generic("Special") } }
          to_gate(gate, {{ from = "custom", body = {
            kind = "tool-gate.tools.advertise", source = "custom", tools = {{ name = "echo", display = display }},
          } }})
        end
        advertise("")
        assert(#_deliver_trace == 0 and #_send_trace == 1)
        local for_chat = require("frontend.routes").live_routes({}, "tool-gate")
        local function check_rejection(index, source, reason)
          local event = nefor.json.decode(_send_trace[index])
          local body = event.body
          assert(event.from == "tool-gate" and body.kind == "tool-gate.advertise_error")
          assert(body.source == source and body.message:find(reason, 1, true))
          local function shown_from(sender)
            return for_chat { kind = body.kind, body = body, decoded = { from = sender } }
          end
          assert(shown_from(source) == nil)
          local row = shown_from(event.from)
          assert(row.kind == "chat.error.append" and row.non_terminal == true)
          assert(row.title:find(source, 1, true) and row.message == body.message)
        end
        check_rejection(1, "custom", "echo: display.variant case name must be non-empty")
        advertise("special")
        assert(#_deliver_trace == 1 and #_send_trace == 1)
        local forwarded = nefor.json.decode(_deliver_trace[1]).body.tools[1]
        assert(forwarded.display.variant.cases.special.compact.label == "Special")

        gate_writes(gate, {{ body = {
          kind = "tool-gate.advertise_error", source = "other", message = "duplicate tool: echo",
        } }})
        assert(#_send_trace == 2)
        check_rejection(2, "other", "duplicate tool: echo")
        "#,
    )
    .exec()
    .expect("advertise tools");
}

#[test]
fn gate_warns_when_an_invocation_has_no_valid_scope_for_instruction_notices() {
    let lua = Lua::new();
    install_stub_nefor_with_send_and_deliver_recorders(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local warnings = {}
        nefor.log.warn = function(message, fields) warnings[#warnings + 1] = { message, fields } end
        local gate = assert(require("libs.compositors.tools").gate_spec("tool-gate", { "fake" }, { instruction_cwd = "." }))
        to_gate(gate, {
          { type = "event", from = "mag", body = { kind = "tool-gate.tool.invoke", id = "run/cap-1",
            from = "lead.run-tool", name = "read_file", args = { path = "a.txt" } } },
          { type = "event", from = "mag", body = { kind = "tool.result", id = "run/cap-1", output = "text" } },
        })
        assert(#warnings == 1, "only the invocation is reported")
        assert(warnings[1][1] == "tool-gate: instruction notice suppressed for invalid scope")
        assert(warnings[1][2].tool == "read_file" and warnings[1][2].reason == "missing invocation provenance")
        assert(#_deliver_trace == 2, "the gate still decides the call")
        "#,
    )
    .exec()
    .expect("report an invocation without provenance");
}

#[test]
fn tool_gate_wrapper_emits_instruction_reminder_on_outbound_folder_touching_invoke() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // The wrapper records private context metadata from tools.advertise,
    // then uses it to derive folders for outbound tool.invoke calls. The
    // emitted reminder lists instruction files only; it does not include
    // their contents.
    let tempdir = tempfile::tempdir().expect("tempdir");
    let dir = tempdir.path().join("proj");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("AGENTS.md"), "PROJECT-MARKER-RULES\n").expect("write");
    let touched = dir.join("file.txt");

    let lua = Lua::new();
    install_stub_nefor_with_send_and_deliver_recorders(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");

    let touched_str = touched.display().to_string();
    lua.load(format!(
        r#"
        local tools = require("libs.compositors.tools")
        local spec = tools.gate_spec("tool-gate", {{ "fake-binary" }}, {{ instruction_cwd = ".", agentic_loop = require("libs.agentic-loop") }})
        to_gate(spec, {{
            -- Private advertisement teaches the wrapper how to derive folders.
            {{ type = "event", from = "basic-tools",
              body = {{ kind = "tool-gate.tools.advertise", source = "basic-tools",
                       tools = {{
                         {{ name = "read_file", description = "", parameters = {{}},
                            display = require("nefor.tool_display").generic("Read"),
                            context = {{ folders = {{ {{ from = "file_path", arg = "path" }} }} }} }},
                       }} }} }},
            {{ type = "event", from = "mag",
              body = {{ kind = "mag.run_started", run_id = "lead-run", run_name = "lead",
                       session_id = "session-1", scope = "r1", principal = "lead" }} }},
            -- A valid custom/direct MAG run is explicitly untrusted: its tool
            -- call still reaches the gate, but it is ineligible for notices.
            {{ type = "event", from = "mag",
              body = {{ kind = "mag.run_started", run_id = "direct-run", run_name = "custom",
                       session_id = "session-1", scope = "r2", principal = "untrusted" }} }},
            {{ type = "event", from = "mag",
              body = {{ kind = "tool-gate.tool.invoke", id = "r2/cap-direct",
                       from = "custom.run-tool", name = "read_file", args = {{ path = "{p}" }},
                       invocation = {{ session_id = "session-1", run_id = "direct-run",
                         run_scope = "r2", actor_id = "custom.run-tool",
                         capability_id = "r2/cap-direct", principal = "untrusted" }} }} }},
            -- Folder-touching lead call: must trigger instruction reminder.
            {{ type = "event", from = "mag",
              body = {{ kind = "tool-gate.tool.invoke", id = "r1/cap-1",
                       from = "lead.run-tool", name = "read_file", args = {{ path = "{p}" }},
                       invocation = {{ session_id = "session-1", run_id = "lead-run",
                         run_scope = "r1", actor_id = "lead.run-tool",
                         capability_id = "r1/cap-1", principal = "lead" }} }} }},
            -- No instruction files under cwd in this test, so this contributes no reminder.
            {{ type = "event", from = "agentic-loop",
              body = {{ kind = "tool-gate.tool.invoke", id = "call-2",
                       name = "shell.script", args = {{ script = "echo hi", cwd = ".", timeout = {{ present = false, milliseconds = 0 }} }} }} }},
        }})
        "#,
        p = touched_str,
    ))
    .exec()
    .expect("drive the gate actor");

    // engine.send recorded any new AGENTS.md envelope emissions.
    let send_trace: Table = lua.globals().get("_send_trace").expect("send_trace");
    let send_len = send_trace.len().expect("len") as usize;
    let sent: Vec<String> = (1..=send_len)
        .map(|i| send_trace.get::<String>(i).expect("entry"))
        .collect();

    // engine.record_write recorded the verbatim forwards of the tool.invoke
    // envelopes to the binary — both should land regardless of
    // path-touching status (the wrapper still forwards every envelope
    // it sees).
    let deliver_trace: Table = lua.globals().get("_deliver_trace").expect("deliver_trace");
    let deliver_len = deliver_trace.len().expect("len") as usize;
    let delivered: Vec<String> = (1..=deliver_len)
        .map(|i| deliver_trace.get::<String>(i).expect("entry"))
        .collect();

    // Both tool.invoke envelopes and the advertise envelope must have been forwarded to the
    // binary (the loader is additive, never blocks the underlying
    // call).
    let invoke_count = delivered
        .iter()
        .filter(|p| p.contains("tool-gate.tool.invoke"))
        .count();
    assert_eq!(
        invoke_count, 3,
        "wrapper must forward every tool.invoke verbatim, including the direct invoke; got: {delivered:?}"
    );

    // Among the engine.send-published envelopes, exactly one must be
    // the instruction reminder for the project dir. The bash call
    // contributed no project reminder.
    let agents_envelopes: Vec<&String> = sent
        .iter()
        .filter(|p| {
            p.contains("chat.instruction.notice")
                && p.contains("AGENTS.md")
                && p.contains(&dir.display().to_string())
        })
        .collect();
    assert_eq!(
        agents_envelopes.len(),
        1,
        "expected exactly one instruction reminder carrying AGENTS.md; got {} in {sent:?}",
        agents_envelopes.len()
    );
    let agents_payload = agents_envelopes[0];
    assert!(
        agents_payload.contains("\"principal\":\"lead\"")
            && agents_payload.contains("\"capability_id\":\"r1/cap-1\""),
        "instruction notice must preserve validated provenance: {agents_payload}"
    );
    assert!(
        agents_payload.contains("Contents are not loaded automatically"),
        "instruction reminder must be low-authority: {agents_payload}"
    );
    assert!(
        !agents_payload.contains("PROJECT-MARKER-RULES"),
        "instruction reminder must not include file contents: {agents_payload}"
    );
    let dir_str = dir.display().to_string();
    assert!(
        agents_payload.contains(&dir_str),
        "AGENTS.md envelope must reference the dir that triggered it: {agents_payload}"
    );
}

#[test]
fn gate_wrappers_isolate_instruction_context_and_history_in_one_vm() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("project");
    std::fs::write(dir.path().join("AGENTS.md"), "PROJECT-RULES\n").expect("write");

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");
    lua.globals()
        .set("project", dir.path().to_str().expect("UTF-8 path"))
        .expect("set fixture path");
    lua.load(
        r#"
        local trace = {}
        nefor.engine.send = function(payload)
          trace[#trace + 1] = nefor.json.decode(payload).body
        end
        nefor.engine.record_write = function(peer, payload)
          trace[#trace + 1] = { peer = peer, body = nefor.json.decode(payload).body }
          return true
        end

        local tools = require("libs.compositors.tools")
        local function gate(name)
          local spec = assert(tools.gate_spec(name, { "fake-binary" }, {
            instruction_cwd = project, publish_action_scope = true,
          }))
          to_gate(spec, {{ type = "event", from = "mag", body = {
            kind = "mag.run_started", run_id = "lead-run", run_name = "lead",
            session_id = "session-1", scope = "r1", principal = "lead",
          } }})
          return spec
        end
        local a, b = gate("gate-a"), gate("gate-b")
        local function advertise(spec, arg)
          to_gate(spec, {{ type = "event", from = "basic-tools", body = {
            kind = spec.name .. ".tools.advertise", source = "basic-tools",
            tools = {{ name = "read_file", display = require("nefor.tool_display").generic("Read"),
              context = { folders = {{ from = "file_path", arg = arg }} } }},
          } }})
        end
        local function source_dispatch(spec, args, expected_root)
          trace = {}
          gate_writes(spec, {{ type = "event", body = {
            kind = "basic-tools.tool.invoke", name = "read_file", args = args,
            invocation = { conversation_id = "conversation-1" },
          } }})
          if expected_root then
            assert(#trace == 2 and trace[1].kind == "tool.action_scope_entered"
              and trace[1].root == expected_root, spec.name .. " must resolve its own advertised context")
          else
            assert(#trace == 1, spec.name .. " must not use another gate's or a replayed advertisement")
          end
          assert(trace[#trace].kind == "basic-tools.tool.invoke", "forward the source dispatch last")
        end
        local function invoke(spec, id, args, expected_status)
          trace = {}
          to_gate(spec, {{ type = "event", from = "mag", body = {
            kind = spec.name .. ".tool.invoke", name = "read_file", args = args,
            id = id, from = "lead.run-tool",
            invocation = { session_id = "session-1", run_id = "lead-run", run_scope = "r1",
              actor_id = "lead.run-tool", capability_id = id, principal = "lead" },
          } }})
          if expected_status then
            assert(#trace == 2 and trace[1].kind == "chat.instruction.notice",
              spec.name .. " must emit its own first notice before native delivery")
            assert(trace[1].path == project and trace[1].invocation.capability_id == id)
            assert(trace[1].text:find("\n" .. expected_status .. "\n- AGENTS.md", 1, true),
              spec.name .. " must report only its own read history")
          else
            assert(#trace == 1, spec.name .. " must deduplicate its own notice")
          end
          local delivery = trace[#trace]
          assert(delivery.peer == spec.name and delivery.body.id == id, "invoke must reach the native gate")
        end

        local instructions = { path = project .. "/AGENTS.md" }
        local ordinary = { other_path = project .. "/file.txt" }
        advertise(a, "path")
        source_dispatch(b, instructions)
        source_dispatch(b, ordinary)
        advertise(b, "other_path")
        source_dispatch(a, instructions, project)
        source_dispatch(a, ordinary)
        source_dispatch(b, ordinary, project)

        -- No source dispatch or gate approval is needed for these notices.
        invoke(a, "r1/cap-a1", instructions, "read")
        invoke(b, "r1/cap-b1", ordinary, "unread")
        invoke(a, "r1/cap-a2", instructions)
        invoke(b, "r1/cap-b2", ordinary)
        "#,
    )
    .exec()
    .expect("drive two gate wrappers in one Lua VM");
}

#[test]
fn read_only_discover_instruction_files_returns_no_found_message() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor_with_send_recorder(&lua).expect("stub");
    set_package_path(&lua).expect("set package.path");

    let empty = tempdir.path().join("empty");
    std::fs::create_dir_all(&empty).expect("mkdir");
    let payload: String = lua
        .load(format!(
            r#"
            local actor = require("libs.read-only-tools").build {{ gate = "tool-gate", instruction_cwd = "{empty}",
              instruction_actions = "actions", include = {{ "discover_instruction_files" }} }}
            actor.receive_msg({{
              origin = "agent",
              payload = nefor.json.encode({{
                type = "event",
                body = {{
                  kind = "read-only-tools.tool.invoke",
                  id = "discover-empty",
                  name = "discover_instruction_files",
                  args = {{ path = "{empty}", scope = "subfolders" }},
                }},
              }}),
            }})
            return _send_trace[1]
            "#,
            empty = empty.display(),
        ))
        .eval()
        .expect("run discover");

    assert!(
        payload.contains("No instruction files found"),
        "explicit discovery should answer empty results: {payload}"
    );
}

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn install_stub_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;

    // nefor.fs — real binding, snapshotting NEFOR_DATA_DIR from the env
    // (test sets it before calling install_stub_nefor).
    let data_dir = std::env::var("NEFOR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/empty/nefor-test-data"));
    nefor_lua_executor::lua::bindings::install_fs(
        lua,
        &nefor,
        nefor_lua_executor::paths::DataDir::new(data_dir),
    )?;
    let (callback_tx, _callback_rx) = tokio::sync::mpsc::unbounded_channel();
    nefor_lua_executor::lua::bindings::install_process(lua, &nefor, callback_tx)?;

    let log_tbl = lua.create_table()?;
    let no_op: Function = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    log_tbl.set("info", no_op.clone())?;
    log_tbl.set("warn", no_op.clone())?;
    log_tbl.set("error", no_op.clone())?;
    log_tbl.set("debug", no_op)?;
    nefor.set("log", log_tbl)?;

    let bus_tbl = lua.create_table()?;
    let on_event = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    bus_tbl.set("on_event", on_event)?;
    nefor.set("bus", bus_tbl)?;

    let events_tbl = lua.create_table()?;
    let events_on = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    events_tbl.set("on", events_on)?;
    nefor.set("events", events_tbl)?;

    let engine_tbl = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_exec(lua, &engine_tbl)?;
    let send_fn = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    engine_tbl.set("send", send_fn)?;
    let now_fn = lua.create_function(|_, _: ()| Ok("2026-05-04T00:00:00.000Z".to_owned()))?;
    engine_tbl.set("now", now_fn)?;
    engine_tbl.set(
        "cwd",
        lua.create_function(|_, _: ()| {
            Ok(std::env::current_dir()
                .map_err(mlua::Error::external)?
                .to_string_lossy()
                .into_owned())
        })?,
    )?;
    nefor.set("engine", engine_tbl)?;

    lua.globals().set("nefor", nefor)?;
    // The gate actor reads the bus for its process and publishes the
    // process's lines: `to_gate` hands it bus rows, `gate_writes` lines from
    // the process.
    lua.load(
        r#"
        function to_gate(spec, envs)
          spec.child = { write = function(_, payload) return nefor.engine.record_write(spec.name, payload) end }
          for _, env in ipairs(envs) do
            spec.receive_msg({ origin = "step", payload = nefor.json.encode({
              type = "event", from = env.from, ts = "2026-05-04T00:00:00.000Z", body = env.body,
            }) })
          end
        end
        function gate_writes(spec, envs)
          local lines = {}
          for i, env in ipairs(envs) do lines[i] = nefor.json.encode(env.body) end
          for _, line in ipairs(lines) do spec.on_stdout(line) end
        end
        "#,
    )
    .exec()?;
    Ok(())
}

/// Same as `install_stub_nefor` but `engine.send` records every
/// payload (the first arg) into a global `_send_trace` array so tests
/// can assert on what the wrapper republished.
fn install_stub_nefor_with_send_recorder(lua: &Lua) -> mlua::Result<()> {
    install_stub_nefor(lua)?;
    lua.load(
        r#"
        _send_trace = {}
        nefor.engine.send = function(payload, _target)
            _send_trace[#_send_trace + 1] = payload
        end
        "#,
    )
    .exec()?;
    Ok(())
}

/// Same as `install_stub_nefor_with_send_recorder` but ALSO stubs
/// `nefor.engine.record_write` (recorded into `_deliver_trace`). The
/// AGENTS.md hook lives on the path to the gate process, which calls
/// `engine.record_write` to forward each message to it; we need a
/// stub for that surface or the wrapper errors trying to call nil.
fn install_stub_nefor_with_send_and_deliver_recorders(lua: &Lua) -> mlua::Result<()> {
    install_stub_nefor_with_send_recorder(lua)?;
    lua.load(
        r#"
        _deliver_trace = {}
        nefor.engine.record_write = function(_target, payload)
            _deliver_trace[#_deliver_trace + 1] = payload
          return true
        end
        "#,
    )
    .exec()?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let example = example_dir();
    let example_str = example.display().to_string();
    let lua_root = lua_dir();
    let lua_root_str = lua_root.display().to_string();
    let plugin_lua = repo_root().join("plugins").join("tool-gate").join("lua");
    let plugin_lua_str = plugin_lua.display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example}/?.lua",
          "{example}/?/init.lua",
          "{plugin_lua}/?.lua",
          "{plugin_lua}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        -- examples/nefor-agent/tools.lua reaches the plugin lib via
        -- `require("tool-gate")`. The plugin's `lua/` parent is on
        -- package.path above so that resolves to
        -- plugins/tool-gate/lua/tool-gate/init.lua.
        NEFOR_CONFIG_DIR = "{example}"
        "#,
        example = example_str,
        lua_root = lua_root_str,
        plugin_lua = plugin_lua_str,
    );
    lua.load(&script).exec()
}
#[test]
fn tool_gate_keeps_dumps_when_mag_reuses_a_result_id_after_restart() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());
    let publish = |byte: &str| -> (String, String) {
        let lua = Lua::new();
        install_stub_nefor_with_send_recorder(&lua).expect("stub");
        set_package_path(&lua).expect("set package.path");
        let send: Function = lua
            .load(
                r#"
            local spec = require("libs.compositors.tools").gate_spec("tool-gate", { "fake" },
                { instruction_cwd = ".", agentic_loop = require("libs.agentic-loop") })
            return function(byte)
              gate_writes(spec, { { type = "event", from = "tool-gate", body = {
                kind = "tool.result", id = "same-synthetic-mag-id", name = "read_file",
                output = byte:rep(40 * 1024),
              } } })
              local body = nefor.json.decode(_send_trace[1]).body
              return body.output_path, body.output
            end
        "#,
            )
            .eval()
            .expect("load wrapper");
        send.call(byte).expect("publish result")
    };
    // A fresh VM repeats the same synthesized result ID, but shares the data root.
    let (first, first_summary) = publish("A");
    let (second, second_summary) = publish("B");
    assert_ne!(first, second);
    for (path, summary, byte) in [(first, first_summary, "A"), (second, second_summary, "B")] {
        assert!(summary.contains(&format!("Output written to {path};")));
        assert!(summary.contains(&format!("full content at {path};")));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            byte.repeat(40 * 1024)
        );
        assert!(std::path::Path::new(&path)
            .with_extension("meta.json")
            .is_file());
    }
}
