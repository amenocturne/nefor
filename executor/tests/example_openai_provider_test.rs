//! Provider compositor contracts driven through the production Lua callbacks.

use std::path::PathBuf;

use mlua::{Function, Lua, Table, Value};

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
fn openai_lowering_rejects_non_object_canonical_tool_arguments() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local openai = require("libs.compositors.openai-translator")
        local valid = assert(openai.context_messages({{ role = "assistant", tool_calls = {
          { id = "empty", name = "zero", arguments = {} },
          { id = "required", name = "read", arguments = { path = "x" } },
        }}}))
        for _, call in ipairs(valid[1].tool_calls) do
          local decoded = nefor.json.decode(call["function"].arguments)
          assert(type(decoded) == "table" and not nefor.json.is_array(decoded))
        end
        for _, arguments in ipairs({ "", "{bad", '"scalar"', "null", "[]" }) do
          local request, err = openai.translator("openai").complete({ request_id = "r" }, { messages = {
            { role = "assistant", tool_calls = {{ id = "bad", name = "read", arguments = arguments }} } } })
          assert(request == nil and err.code == "invalid_tool_arguments" and err.message:find("`bad`", 1, true),
            "strict continuation lowering must reject " .. arguments)
        end
        "#,
    )
    .exec()
    .expect("validate strict OpenAI history lowering");
}

fn install_compaction_fixture(lua: &Lua) {
    lua.load(
        r#"
        function compaction_fixture()
          local accepted, sequence = {}, 7
          local function pending(provider, model, request_id, context)
            sequence = sequence + 1
            context = context or { messages = {{ role = "user", content = "frozen context" }} }
            context.watermark = sequence - 1
            local request = { request_id = request_id, conversation_id = "lead", provider = provider,
              model = model, epoch_id = "epoch", history_id = "m1", trigger = "manual",
              context_watermark = context.watermark, history_cutoff = #context.messages }
            local compaction = { status = "pending" }
            for k, v in pairs(request) do compaction[k] = v end
            accepted[sequence] = { request = request, context = context }
            return { kind = "conversation.projection.delta", conversation_id = "lead", sequence = sequence,
              change = { kind = "context_compaction_pending", request_id = request_id, compaction = compaction } }
          end
          local function read(_, conversation_id, request_id, sequence)
            local input = assert(accepted[sequence], "expected accepted event sequence")
            assert(input.request.conversation_id == conversation_id and input.request.request_id == request_id)
            return input
          end
          return read, pending
        end
        "#,
    )
    .exec()
    .expect("install accepted compaction fixture");
}

#[test]
fn provider_adapter_keeps_expanded_requests_private_and_reports_generic_events() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local op = require("libs.compositors.translated-provider")
        local empty_tools = nefor.json.decode("[]")
        local schema = nefor.json.decode([[{
          "type":"object","required":[],
          "properties":{"tags":{"type":"array","prefixItems":[]}}
        }]])
        local spec = op.spawn_spec("ollama", { "/bin/true" }, {
          selected_provider = function() return "ollama" end,
          translator = require("libs.compositors.openai-translator").translator,
          request_additions = { usage = { include = true } },
          conversations = {
            context = function(_, conversation_id)
              assert(conversation_id == "conversation-1")
              return {
                messages = {
                  { role = "system", content = "private system" },
                  { role = "user", content = "private history" },
                },
                watermark = 11,
              }
            end,
            watermark = function() return 11 end,
          },
        })
        spec.to_plugin({{
          type = "event", from = "conversation-manager",
          body = {
            kind = "conversation.provider.invoke", approval_policy = "Default", provider = "ollama",
            request_id = "request-1", conversation_id = "conversation-1",
            watermark = 11, model = "qwen", tools = empty_tools,
            output_schema = schema,
            tool_specs = {{ name = "write_output", description = "private draft", parameters = schema, execution = {{ kind = "routed" }}, owner = "mag-runtime" }},
          },
        }})

        local delivered = _test.delivered()
        assert(#delivered == 1)
        assert(delivered[1].kind == "ollama.completion.request")
        assert(delivered[1].body.request_id == "request-1")
        assert(delivered[1].body.model == "qwen")
        assert(delivered[1].body.request_additions.usage.include == true)
        assert(nefor.json.is_array(delivered[1].body.tools))
        assert(#delivered[1].body.tools == 0)
        assert(nefor.json.is_array(delivered[1].body.output_schema.required))
        assert(nefor.json.is_array(delivered[1].body.tool_specs[1].parameters.required))
        assert(nefor.json.is_array(
          delivered[1].body.tool_specs[1].parameters.properties.tags.prefixItems))
        assert(#delivered[1].body.messages == 2)
        assert(delivered[1].body.messages[1].content == "private system")
        assert(delivered[1].body.messages[2].content == "private history")
        assert(#_test.sent() == 0)

        -- Even a fully expanded native request arriving on the public bus is
        -- inert. Only the compositor may construct and direct-deliver it.
        spec.to_plugin({{
          type = "event", from = "legacy-producer",
          body = {
            kind = "ollama.completion.request", request_id = "leaked",
            messages = {{ role = "user", content = "must not be delivered" }},
          },
        }})
        assert(#_test.delivered() == 0)

        spec.from_plugin({{
          type = "event", from = "ollama",
          body = {
            kind = "ollama.completion.event", request_id = "request-1",
            event = "text_delta", text = "hello", opaque = "preserved",
          },
        }})
        local sent = _test.sent()
        assert(#sent == 1)
        assert(sent[1].kind == "conversation.provider.event.reported")
        assert(sent[1].body.provider == "ollama")
        assert(sent[1].body.request_id == "request-1")
        assert(sent[1].body.event == "text_delta")
        assert(sent[1].body.text == "hello" and sent[1].body.opaque == "preserved")

        spec.from_plugin({{
          type = "event", from = "ollama",
          body = {
            kind = "ollama.completion.event", request_id = "request-1",
            event = "completed", result = { text = "hello" },
          },
        }})
        assert(#_test.sent() == 1)
        assert(next(spec._internals.open_requests) == nil)
        "#,
    )
    .exec()
    .expect("drive private provider request lifecycle");
}

#[test]
fn provider_adapter_keeps_newer_model_selection_pending_after_a_stale_ack() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local spec = require("libs.compositors.translated-provider").spawn_spec(
          "openrouter", { "/bin/true" }, {
            selected_provider = function() return "openrouter" end,
            translator = require("libs.compositors.openai-translator").translator,
            conversations = { context = function() return { messages = {} } end },
          })
        spec.to_plugin({{ type = "event", from = "chat", body = {
          kind = "chat.model.set", provider = "openrouter", model = "older",
        } }})
        spec.to_plugin({{ type = "event", from = "chat", body = {
          kind = "chat.model.set", provider = "openrouter", model = "newer",
        } }})
        _test.delivered()

        spec.from_plugin({{ type = "event", from = "openrouter", body = {
          kind = "openrouter.model.set_ack", model = "older",
        } }})
        _test.sent()
        spec.from_plugin({{ type = "event", from = "openrouter", body = {
          kind = "openrouter.turn.error", message = "newer was rejected",
        } }})
        local sent = _test.sent()
        assert(#sent == 1)
        assert(sent[1].kind == "chat.model.set_failed")
        assert(sent[1].body.provider == "openrouter")
        assert(sent[1].body.model == "newer")
        assert(sent[1].body.error == "newer was rejected")

        -- A failed model list says nothing about a selection made meanwhile.
        _test.sent()
        spec.to_plugin({{ type = "event", from = "chat", body = {
          kind = "chat.model.set", provider = "openrouter", model = "newest" } }})
        _test.sent()
        spec.from_plugin({{ type = "event", from = "openrouter", body = {
          kind = "openrouter.models.list_failed", message = "offline" } }})
        sent = _test.sent()
        assert(#sent == 1 and sent[1].kind == "chat.models.list_failed")
        assert(sent[1].body.provider == "openrouter" and sent[1].body.message == "offline")
        spec.from_plugin({{ type = "event", from = "openrouter", body = {
          kind = "openrouter.model.set_ack", model = "newest" } }})
        sent = _test.sent()
        assert(#sent == 1 and sent[1].kind == "chat.model.set_ack")
        "#,
    )
    .exec()
    .expect("correlate stale model acknowledgement");
}

#[test]
fn provider_adapter_cancels_private_request_without_publishing_native_control() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local op = require("libs.compositors.translated-provider")
        local spec = op.spawn_spec("ollama", { "/bin/true" }, {
          selected_provider = function() return "ollama" end,
          translator = require("libs.compositors.openai-translator").translator,
          conversations = {
            context = function()
              return { messages = {{ role = "user", content = "hello" }}, watermark = 1 }
            end,
          },
        })
        spec.to_plugin({{
          type = "event", from = "conversation-manager",
          body = {
            kind = "conversation.provider.invoke", approval_policy = "Default", provider = "ollama",
            request_id = "request-2", conversation_id = "conversation-1", watermark = 1,
          },
        }})
        assert(#_test.delivered() == 1)
        spec.to_plugin({{
          type = "event", from = "conversation-manager",
          body = { kind = "conversation.provider.cancel", request_id = "request-2" },
        }})
        local delivered = _test.delivered()
        assert(#delivered == 1)
        assert(delivered[1].kind == "ollama.completion.cancel")
        assert(delivered[1].body.request_id == "request-2")
        spec.from_plugin({{ type = "event", from = "ollama", body = {
          kind = "ollama.completion.event", request_id = "request-2", event = "text_delta", text = "late" } }})
        assert(#_test.sent() == 0, "nothing more is reported about a cancelled request")
        "#,
    )
    .exec()
    .expect("cancel private provider request");
}

fn install_stub_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;

    // log.* — no-op
    let log_tbl = lua.create_table()?;
    let no_op: Function = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    log_tbl.set("info", no_op.clone())?;
    log_tbl.set("warn", no_op.clone())?;
    log_tbl.set("error", no_op.clone())?;
    log_tbl.set("debug", no_op.clone())?;
    nefor.set("log", log_tbl)?;

    // bus.on_event — accept handler registrations as a no-op. The
    let bus_tbl = lua.create_table()?;
    let on_event = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    bus_tbl.set("on_event", on_event)?;
    nefor.set("bus", bus_tbl)?;

    // engine — record `deliver(peer, payload)` and `send(payload)` calls
    // into globals that tests inspect via `_test`.
    let engine_tbl = lua.create_table()?;
    let sent_log = lua.create_table()?;
    lua.globals().set("_sent_log", sent_log)?;
    let send_fn = lua.create_function(|lua, args: mlua::Variadic<Value>| {
        let payload = match args.first() {
            Some(Value::String(s)) => s.to_str()?.to_owned(),
            _ => return Ok(()),
        };
        let json: Table = lua.globals().get::<Table>("nefor")?.get::<Table>("json")?;
        let decode: Function = json.get("decode")?;
        let decoded: Value = decode.call(lua.create_string(&payload)?)?;
        let env: Table = match decoded {
            Value::Table(t) => t,
            _ => return Ok(()),
        };
        let body: Table = env
            .get::<Value>("body")?
            .as_table()
            .cloned()
            .unwrap_or(lua.create_table()?);
        let message_role: Value = match body.get::<Value>("message").ok() {
            Some(Value::Table(m)) => m.get::<Value>("role").unwrap_or(Value::Nil),
            _ => Value::Nil,
        };
        let log: Table = lua.globals().get("_sent_log")?;
        let row = lua.create_table()?;
        row.set("from", env.get::<Value>("from")?)?;
        row.set("kind", body.get::<Value>("kind").unwrap_or(Value::Nil))?;
        row.set("body", body.clone())?;
        row.set(
            "chat_id",
            body.get::<Value>("chat_id").unwrap_or(Value::Nil),
        )?;
        row.set("role", message_role)?;
        let n = log.len()?;
        log.set(n + 1, row)?;
        Ok(())
    })?;
    engine_tbl.set("send", send_fn)?;
    let now_fn = lua.create_function(|_, _: ()| Ok("2026-05-07T00:00:00.000Z".to_owned()))?;
    engine_tbl.set("now", now_fn)?;

    let delivered_log = lua.create_table()?;
    lua.globals().set("_delivered_log", delivered_log)?;
    let deliver_fn = lua.create_function(|lua, (peer, payload): (String, String)| {
        // Decode the payload to surface the body fields tests assert on.
        let json: Table = lua.globals().get::<Table>("nefor")?.get::<Table>("json")?;
        let decode: Function = json.get("decode")?;
        let decoded: Value = decode.call(lua.create_string(&payload)?)?;
        let body: Table = match decoded {
            Value::Table(t) => t.get::<Value>("body")?,
            _ => Value::Nil,
        }
        .as_table()
        .cloned()
        .unwrap_or(lua.create_table()?);
        let kind: String = body
            .get::<Value>("kind")
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        let chat_id: Value = body.get("chat_id").unwrap_or(Value::Nil);
        let conversation_id: Value = body.get("conversation_id").unwrap_or(Value::Nil);
        let message_role: Value = match body.get::<Value>("message").ok() {
            Some(Value::Table(m)) => m.get::<Value>("role").unwrap_or(Value::Nil),
            _ => Value::Nil,
        };
        let message_content: Value = match body.get::<Value>("message").ok() {
            Some(Value::Table(m)) => m.get::<Value>("content").unwrap_or(Value::Nil),
            _ => Value::Nil,
        };
        let log: Table = lua.globals().get("_delivered_log")?;
        let row = lua.create_table()?;
        row.set("peer", lua.create_string(&peer)?)?;
        row.set("kind", lua.create_string(&kind)?)?;
        row.set("chat_id", chat_id)?;
        row.set("conversation_id", conversation_id)?;
        row.set("role", message_role)?;
        row.set("content", message_content)?;
        row.set("body", body)?;
        let n = log.len()?;
        log.set(n + 1, row)?;
        Ok(true)
    })?;
    engine_tbl.set("record_write", deliver_fn)?;
    nefor.set("engine", engine_tbl)?;

    // plugins.spawn — no-op; tests drive to_plugin directly.

    lua.globals().set("nefor", nefor)?;

    // _test surface
    let test_tbl = lua.create_table()?;
    let delivered_fn = lua.create_function(|lua, _: ()| {
        let log: Table = lua.globals().get("_delivered_log")?;
        // Snapshot — wipe the log so subsequent calls in the same test
        // see only new deliveries.
        let snap = lua.create_table()?;
        let len = log.len()?;
        for i in 1..=len {
            let row: Value = log.get(i)?;
            snap.set(i, row)?;
        }
        let fresh = lua.create_table()?;
        lua.globals().set("_delivered_log", fresh)?;
        Ok(snap)
    })?;
    test_tbl.set("delivered", delivered_fn)?;
    let sent_fn = lua.create_function(|lua, _: ()| {
        let log: Table = lua.globals().get("_sent_log")?;
        let snap = lua.create_table()?;
        let len = log.len()?;
        for i in 1..=len {
            let row: Value = log.get(i)?;
            snap.set(i, row)?;
        }
        let fresh = lua.create_table()?;
        lua.globals().set("_sent_log", fresh)?;
        Ok(snap)
    })?;
    test_tbl.set("sent", sent_fn)?;
    lua.globals().set("_test", test_tbl)?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let example = example_dir();
    let example_str = example.display().to_string();
    let lua_root = lua_dir();
    let lua_root_str = lua_root.display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example}/?.lua",
          "{example}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        NEFOR_CONFIG_DIR = "{example}"

        local provider = require("libs.compositors.translated-provider")
        local build = provider.spawn_spec
        provider.spawn_spec = function(...)
            local spec = build(...)
            spec.send = function(value) return nefor.engine.record_write(spec.name, nefor.json.encode(value)) end
            return spec
        end

        "#,
        example = example_str,
        lua_root = lua_root_str,
    );
    lua.load(&script).exec()
}

#[test]
fn provider_output_errors_and_capability_loss_release_exact_requests_once() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(r#"
      local spec = require("libs.compositors.translated-provider").spawn_spec("owner", {"/bin/true"}, {
        selected_provider = function() return "owner" end,
        translator = require("libs.compositors.openai-translator").translator,
        conversations = {
          context = function() return {messages = {}, watermark = 1} end,
          watermark = function() return 1 end,
        },
      })
      local function invoke(id)
        spec.to_plugin({{type="event", from="conversation-manager", body={
          kind = "conversation.provider.invoke", approval_policy = "Default", provider="owner", request_id=id,
          conversation_id="conversation", watermark=1,
        }}})
      end
      invoke("rejected-output")
      spec.from_plugin({{type="event", from="owner", body={
        kind="owner.completion.event", request_id="rejected-output", event="error",
        message="output admission failed", error_category="output_admission_failed", effects="unknown",
      }}})
      local sent = _test.sent()
      assert(#sent == 1 and sent[1].body.request_id == "rejected-output")
      assert(sent[1].body.event == "error" and sent[1].body.effects == "unknown")
      assert(next(spec._internals.open_requests) == nil)
      spec.from_plugin({{type="event", from="owner", body={
        kind="owner.completion.event", request_id="rejected-output", event="completed",
      }}})
      assert(#_test.sent() == 0, "stale success is inert")
      invoke("unknown")
      _test.delivered()
      local process = require("libs.compositors.translated-provider").json_lines(spec)
      process.child = { write = function(_, line) return nefor.engine.record_write(spec.name, line) end }
      local fault = {type="event", from="engine", body={
        kind="engine.plugin_transport_failed", plugin="owner", phase="write", reason={kind="write_io"},
      }}
      process.receive_msg({origin="engine", payload=nefor.json.encode(fault)})
      process.read_old({{origin="step", payload=nefor.json.encode(fault)}}, 1)
      assert(#_test.sent() == 0, "bus rows cannot act as a process observation")
      _test.delivered()
      spec.process_lost(spec.name)
      assert(#_test.delivered() == 0, "transport fact must not use failed peer's pipe")
      sent = _test.sent()
      assert(#sent == 1 and sent[1].body.request_id == "unknown")
      assert(sent[1].body.error.outcome == "unknown")
      assert(next(spec._internals.open_requests) == nil)
      invoke("later")
      assert(spec._internals.open_requests.later ~= nil)
    "#).exec().expect("provider owner settlement");
}

#[test]
fn routed_provider_refusal_is_local_until_process_loss() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(r#"
      local accepted_compaction, pending = compaction_fixture()
      local log, cursor = {}, 0
      local send = nefor.engine.send
      nefor.engine.send = function(payload)
        send(payload)
        log[#log + 1] = {origin="step", payload=payload}
      end
      local spec = require("libs.compositors.translated-provider").spawn_spec("owner", {"/bin/true"}, {
        selected_provider = function() return "owner" end,
        translator=require("libs.mock-provider.compacting").translator, conversations={
          context=function() return {messages={{role="user", content="context"}}, watermark=1} end,
          watermark=function() return 1 end,
          accepted_compaction=accepted_compaction,
        },
      })
      local process = require("libs.compositors.translated-provider").json_lines(spec)
      process.child = { write = function(_, line) return nefor.engine.record_write(spec.name, line) end }
      local function drain()
        while cursor < #log do
          local stop = #log
          for i=cursor+1,stop do process.receive_msg(log[i]) end
          cursor = stop
        end
      end
      local function publish(body, from)
        nefor.engine.send(nefor.json.encode({type="event", from=from or "consumer", body=body}))
        drain()
      end
      publish {kind = "conversation.provider.invoke", approval_policy = "Default", provider="owner", request_id="completion",
        conversation_id="lead", watermark=1}
      publish(pending("owner", "model", "compact"), "conversation-manager")
      local deliver = nefor.engine.record_write
      nefor.engine.record_write = function(peer,payload)
        if nefor.json.decode(payload).body.kind == "owner.model.set" then
          return nil, {code="writer_closed", message="model write refused"}
        end
        return deliver(peer,payload)
      end
      publish {kind="chat.model.set", provider="owner", model="model"}
      nefor.engine.record_write = deliver
      assert(spec._internals.open_requests.completion)
      local model_failures = 0
      for _,entry in ipairs(log) do
        local body=nefor.json.decode(entry.payload).body
        assert(body.kind~="conversation.provider.event.reported" and body.kind~="conversation.context.compact.failed")
        if body.kind=="chat.model.set_failed" then
          model_failures = model_failures + 1
          assert(body.model=="model" and body.error=="model write refused")
        end
      end
      assert(model_failures==1)
      spec.process_lost(spec.name)
      local counts = {}
      for _,entry in ipairs(log) do
        local body=nefor.json.decode(entry.payload).body
        counts[body.kind]=(counts[body.kind] or 0)+1
        if body.kind=="conversation.provider.event.reported" then
          assert(body.request_id=="completion" and body.event=="error" and body.error.outcome=="unknown")
        elseif body.kind=="conversation.context.compact.failed" then
          assert(body.request_id=="compact" and body.error.outcome=="unknown")
        end
      end
      assert(counts["conversation.provider.event.reported"]==1)
      assert(counts["conversation.context.compact.failed"]==1)
      assert(counts["chat.model.set_failed"]==1)
      assert(next(spec._internals.open_requests)==nil)
      local before=#log
      spec.from_plugin({{type="event",from="owner",body={kind="owner.model.set_ack",model="model"}}})
      spec.from_plugin({{type="event",from="owner",body={kind="owner.completion.event",request_id="completion",event="completed"}}})
      spec.from_plugin({{type="event",from="owner",body={kind="owner.compaction.result",
        request_id="compact",model="model",model_context_artifact={items={{type="compaction",encrypted_content="late"}}}}}})
      assert(#log==before,"late acknowledgments are inert")
      spec.process_lost(spec.name)
      local function count(kind)
        local n=0
        for _,entry in ipairs(log) do if nefor.json.decode(entry.payload).body.kind==kind then n=n+1 end end
        return n
      end
      assert(count("chat.model.set_failed")==1 and count("conversation.context.compact.failed")==1,
        "duplicate scoped loss is inert")
      publish(pending("owner", "model", "scoped"), "conversation-manager")
      spec.process_lost(spec.name)
      assert(count("conversation.context.compact.failed")==2,"surviving queue loss settles compaction")
      publish {kind = "conversation.provider.invoke", approval_policy = "Default",provider="owner",request_id="later",conversation_id="lead",watermark=1}
      assert(spec._internals.open_requests.later~=nil,"surviving provider accepts later work")
    "#).exec().expect("routed provider local failure observation");
}

fn run_agent_test(file: &str) {
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    let path = repo_root().join("tests/lua/nefor-agent").join(file);
    lua.load(std::fs::read_to_string(&path).unwrap())
        .set_name(path.display().to_string())
        .exec()
        .unwrap();
}

#[test]
fn an_openai_provider_of_the_agent_can_be_an_ordinary_table() {
    run_agent_test("openai_test.lua");
}

#[test]
fn a_provider_counts_what_its_accounts_have_used() {
    run_agent_test("provider_accounts_test.lua");
}

#[test]
fn a_chatgpt_provider_of_the_agent_can_be_an_ordinary_table() {
    run_agent_test("chatgpt_test.lua");
}

#[test]
fn canonical_retry_reports_only_pending_current_requests() {
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(
        r#"
      local spec = require("libs.compositors.translated-provider").spawn_spec("native", {"/bin/true"}, {
        selected_provider = function() return "native" end,
        translator = require("libs.compositors.openai-translator").translator,
        conversations = {context = function()
          return {messages={{role="user",content="hello"}},watermark=1}
        end},
      })
      local function invoke(id)
        spec.to_plugin({{type="event",from="conversation-manager",body={
          kind="conversation.provider.invoke",provider="native",approval_policy="Default",
          request_id=id,conversation_id="lead",watermark=1}}})
        _test.delivered()
      end
      local function progress(id, phase)
        spec.from_plugin({{type="event",from="native",body={kind="native.completion.event",
          request_id=id,event="retry",phase=phase,round=1,max_rounds=6,
          attempt=phase == "round" and 8 or 7,max_attempts=8,
          next_round=phase == "round" and 2 or 1,next_attempt=phase == "round" and 1 or 8,
          total_attempts=phase == "round" and 8 or 7,
          delay_ms=60000,category="rate_limit",status=429,
          message="HTTP429; round 1/6; next send in 60s"}}})
      end
      progress("unknown", "round")
      assert(#_test.sent() == 0)
      invoke("live")
      for _, phase in ipairs({"attempt", "round"}) do
        progress("live", phase)
        local sent = _test.sent()
        assert(#sent == 1)
        local event = sent[1].body
        assert(event.kind == "conversation.provider.event.reported" and event.event == "retry")
        assert(event.phase == phase and event.max_rounds == 6 and event.max_attempts == 8)
        assert(event.attempt == (phase == "round" and 8 or 7))
        assert(event.total_attempts == event.attempt)
        assert(event.next_round == (phase == "round" and 2 or 1))
        assert(event.next_attempt == (phase == "round" and 1 or 8))
        assert(event.category == "rate_limit" and event.status == 429)
        assert(spec._internals.open_requests.live)
      end
      -- ChatGPT's separate retry vocabulary has no transport-round phase;
      -- preserve its canonical reporting without inventing a native safe toast.
      spec.from_plugin({{type="event",from="native",body={kind="native.completion.event",
        request_id="live",event="retry",attempt=1,delay_ms=100,message="provider-specific"}}})
      local other_retry = _test.sent()
      assert(#other_retry == 1 and other_retry[1].body.kind == "conversation.provider.event.reported")
      spec.to_plugin({{type="event",from="conversation-manager",body={
        kind="conversation.provider.cancel",request_id="live"}}})
      progress("live", "round")
      assert(#_test.sent() == 0)
      invoke("finished")
      spec.from_plugin({{type="event",from="native",body={kind="native.completion.event",
        request_id="finished",event="completed",result={text="done"}}}})
      _test.sent()
      progress("finished", "round")
      assert(#_test.sent() == 0)
      spec.from_plugin({{type="event",from="native",body={
        kind="conversation.provider.event.reported", request_id="unknown", provider="native",
        event="retry", phase="round", message="not admitted", delay_ms=10}}})
      assert(#_test.sent() == 0, "native pipe cannot bypass admission with an already formed report")
    "#,
    )
    .exec()
    .expect("canonical progress visibility and cancellation guards");
}
