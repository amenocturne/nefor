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
fn example_chatgpt_command_has_no_web_search_bypass_and_compositor_advertises_routed_tools() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local command = require("runtime.provider-command")
        local argv = command.chatgpt("/bin/chatgpt-provider", {
          name = "chatgpt", base_url = "http://localhost",
          web_search = "cached", extra_args = { "--future", "value" },
        })
        local expected = {
          "/bin/chatgpt-provider", "--name", "chatgpt",
          "--base-url", "http://localhost", "--future", "value",
        }
        assert(#argv == #expected)
        for i, value in ipairs(expected) do assert(argv[i] == value) end

        local spec = require("libs.compositors.provider").spawn_spec(
          "chatgpt", { "/bin/true" }, {
            selected_provider = function() return "chatgpt" end,
            translator = require("chatgpt-provider").translator, tool_gate = "selected-gate",
            conversations = { context = function() return { messages = {} } end },
          })
        spec.to_plugin({{ type = "event", from = "selected-gate", body = {
          kind = "selected-gate.hello",
        } }})
        local sent = _test.sent()
        assert(#sent == 1)
        assert(sent[1].kind == "selected-gate.tools.advertise")
        assert(sent[1].body.source == "chatgpt")
        assert(#sent[1].body.tools == 6)
        local expected_tools = {
          web_search = true, web_open = true, web_click = true,
          web_find = true, web_image_search = true, web_screenshot = true,
        }
        for _, web in ipairs(sent[1].body.tools) do
          assert(expected_tools[web.name])
          expected_tools[web.name] = nil
          assert(web.execution.kind == "routed")
          assert(web.execution.provider == nil)
        end
        assert(next(expected_tools) == nil)
        "#,
    )
    .exec()
    .expect("verify ChatGPT command and provider-owned advertisement");
}

#[test]
fn chatgpt_direct_events_preserve_request_ids_and_flat_provider_fields() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local t = require("chatgpt-provider").translator("chatgpt-provider")
        local function translate(request_id, body)
          body.kind = "chatgpt-provider.completion.event"
          body.request_id = request_id
          local event = t.outbound({ type = "event", from = "chatgpt-provider", body = body })
          assert(event.kind == "chatgpt-provider.completion.event")
          assert(event.request_id == request_id and event.chat_id == nil)
          assert(event.output == nil and event.result == nil)
          return event
        end
        local text = translate("request-1", {
          event = "completed", text = "canonical answer", reasoning = "done", finish_reason = "stop",
        })
        assert(text.event == "completed" and text.finish_reason == "stop")
        assert(text.text == "canonical answer" and text.reasoning == "done")

        local args = t.outbound({ type = "event", from = "chatgpt-provider", body = {
          kind = "chatgpt-provider.stream.tool_call_delta", chat_id = "request-2",
          tool_call_id = "item-1", fragment = "{",
        } })
        assert(args.kind == "chatgpt-provider.completion.event" and args.event == "tool_call_delta")
        assert(args.request_id == "request-2" and args.chat_id == nil)
        assert(args.tool_call_id == "item-1" and args.fragment == "{")
        local call = translate("request-2", {
          event = "tool_call", id = "call-1", name = "read_file", arguments = { path = "x" },
        })
        assert(call.event == "tool_call" and call.id == "call-1")
        assert(call.name == "read_file" and call.arguments.path == "x")
        local tools = translate("request-2", {
          event = "completed", text = "", finish_reason = "tool_calls",
        })
        assert(tools.event == "completed" and tools.finish_reason == "tool_calls")

        local delta = translate("request-3", { event = "text_delta", text = "partial" })
        assert(delta.event == "text_delta" and delta.text == "partial")
        local failed = translate("request-3", { event = "error", message = "stream failed" })
        assert(failed.event == "error" and failed.message == "stream failed")
        assert(t.outbound({ type = "event", from = "chatgpt-provider", body = {
          kind = "chatgpt-provider.completion.event", event = "completed", text = "unmatched",
        } }) == nil)
        "#,
    )
    .exec()
    .expect("translate ChatGPT completion events");
}

#[test]
fn openai_lowering_rejects_non_object_canonical_tool_arguments() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local t = require("openai-provider").translator("openai")
        local valid = t.context_message({ role = "assistant", tool_calls = {
          { id = "empty", name = "zero", arguments = {} },
          { id = "required", name = "read", arguments = { path = "x" } },
        }})
        for _, call in ipairs(valid.tool_calls) do
          local decoded = nefor.json.decode(call["function"].arguments)
          assert(type(decoded) == "table" and not nefor.json.is_array(decoded))
        end
        for _, arguments in ipairs({ "", "{bad", '"scalar"', "null", "[]" }) do
          local ok = pcall(t.context_message, { role = "assistant", tool_calls = {
            { id = "bad", name = "read", arguments = arguments },
          }})
          assert(not ok, "strict continuation lowering must reject " .. arguments)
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
              model = model, epoch_id = "epoch", history_id = {1}, trigger = "manual",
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
fn provider_adapter_owns_universal_compaction_lifecycle() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(
        r#"
        local accepted_compaction, pending = compaction_fixture()
        local op = require("libs.compositors.provider")
        local spec = op.spawn_spec("chatgpt", { "/bin/true" }, {
          selected_provider = function() return "chatgpt" end,
          translator = require("chatgpt-provider").translator, tool_gate = "tool-gate",
          conversations = { context = function() error("must not read the live head") end,
            accepted_compaction = accepted_compaction },
        })
        spec.to_plugin({{ type = "event", from = "conversation-manager",
          body = pending("chatgpt", "gpt-5.6-sol", "compact-1") }})
        local delivered = _test.delivered()
        assert(#delivered == 1 and delivered[1].kind == "chatgpt.compaction.request")
        local request = delivered[1].body
        assert(request.conversation_id == "lead" and request.request_id == "compact-1")
        assert(request.model == "gpt-5.6-sol" and request.trigger == "manual")
        assert(#request.messages == 1 and request.messages[1].content == "frozen context")

        local retry = { type = "event", from = "chatgpt", body = { kind = "chatgpt.compaction.retry",
          request_id = "compact-1", attempt = 1, delay_ms = 3200, message = "HTTP 503 Service Unavailable" } }
        spec.from_plugin({retry})
        local notice = _test.sent()
        assert(#notice == 1 and notice[1].kind == "chat.toast" and notice[1].body.id == "compact-1")
        assert(notice[1].body.text == "Compaction retries in 4 s: HTTP 503 Service Unavailable")
        assert(notice[1].body.ttl_ms > 3200, "the notice lasts until the next attempt")

        spec.from_plugin({{
          type = "event", from = "chatgpt",
          body = {
            kind = "chatgpt.compaction.result",
            request_id = "compact-1",
            model = "gpt-5.6-sol",
            model_context_artifact = {
              kind = "responses.compaction",
              items = {{ type = "compaction", encrypted_content = "sealed" }},
            },
          },
        }})
        local sent = _test.sent()
        assert(#sent == 1)
        spec.from_plugin({retry})
        assert(#_test.sent() == 0, "a settled compaction reports no retry")
        assert(sent[1].kind == "conversation.context.compact.complete")
        assert(sent[1].body.request_id == "compact-1")
        local checkpoint = sent[1].body.checkpoint
        assert(checkpoint.format == "chatgpt.responses.compaction.v1")
        assert(checkpoint.artifact.items[1].encrypted_content == "sealed")

        spec.to_plugin({{ type = "event", from = "conversation-manager",
          body = pending("chatgpt", "gpt-5.6-sol", "compact-failure") }})
        local failure = { type = "event", from = "chatgpt", body = {
          kind = "chatgpt.compaction.result", request_id = "compact-failure",
          error = { code = "provider_unavailable", message = "service unavailable" } } }
        spec.from_plugin({failure, failure})
        sent = _test.sent()
        assert(#sent == 1 and sent[1].kind == "conversation.context.compact.failed")
        assert(sent[1].body.request_id == "compact-failure" and sent[1].body.conversation_id == "lead")
        assert(sent[1].body.error.code == "provider_unavailable" and sent[1].body.error.message == "service unavailable")
        "#,
    )
    .exec()
    .expect("drive universal compaction lifecycle");
}

#[test]
fn provider_adapter_normalizes_structured_compaction_errors() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(
        r#"
        local accepted_compaction, pending = compaction_fixture()
        package.preload["refusing-provider"] = function()
          return { translator = function(name)
            local t = require("openai-provider").translator(name)
            t.compaction_capability = function() return {kind="supported"} end
            t.compact_context = function()
              return nil, { code = "request_shape_invalid", message = "bad compaction request",
                detail = { field = "model" } }
            end
            return t
          end }
        end
        local op = require("libs.compositors.provider")
        local spec = op.spawn_spec("broken", { "/bin/true" }, {
          selected_provider = function() return "broken" end,
          translator = require("refusing-provider").translator,
          conversations = { context = function() error("must not read the live head") end,
            accepted_compaction = accepted_compaction },
        })
        spec.to_plugin({{ type = "event", from = "conversation-manager",
          body = pending("broken", "m", "compact-table-error") }})
        local sent = _test.sent()
        assert(#sent == 1)
        assert(sent[1].kind == "conversation.context.compact.failed")
        assert(sent[1].body.error.code == "request_shape_invalid")
        assert(sent[1].body.error.message == "bad compaction request")
        assert(sent[1].body.error.detail.field == "model")
        assert(not sent[1].body.error.message:find("table: 0x", 1, true))
        "#,
    )
    .exec()
    .expect("normalize table-valued compaction error");
}

#[test]
fn provider_adapter_recovers_the_concrete_missing_model_failure() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(
        r#"
        local accepted_compaction, pending = compaction_fixture()
        package.preload["returning-provider"] = function()
          return { translator = function(name)
            local t = require("openai-provider").translator(name)
            t.compaction_capability = function() return {kind="supported"} end
            t.compact_context = function()
              return nil, { code = "provider_compaction_failed",
                message = "no model configured for this request",
                context = { field = "model", provider = name } }
            end
            return t
          end }
        end
        local spec = require("libs.compositors.provider").spawn_spec("returned", { "/bin/true" }, {
          selected_provider = function() return "returned" end,
          translator = require("returning-provider").translator,
          conversations = { context = function() error("must not read the live head") end,
            accepted_compaction = accepted_compaction },
        })
        spec.to_plugin({{ type = "event", from = "conversation-manager",
          body = pending("returned", "m", "compact-returned-error") }})
        local failure = _test.sent()[1].body.error
        assert(failure.code == "provider_compaction_failed")
        assert(failure.message:find("no model configured", 1, true))
        assert(failure.detail.field == "model" and failure.detail.provider == "returned")
        assert(not failure.message:find("table: 0x", 1, true))
        "#,
    )
    .exec()
    .expect("recover concrete missing-model compaction failure");
}

#[test]
fn unsupported_provider_returns_universal_compaction_failure() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(
        r#"
        local accepted_compaction, pending = compaction_fixture()
        local op = require("libs.compositors.provider")
        local spec = op.spawn_spec("ollama", { "/bin/true" }, {
          selected_provider = function() return "ollama" end,
          translator = require("openai-provider").translator,
          conversations = { context = function() error("must not read the live head") end,
            accepted_compaction = accepted_compaction },
        })
        spec.to_plugin({{ type = "event", from = "conversation-manager",
          body = pending("ollama", "m", "compact-2") }})
        local sent = _test.sent()
        assert(#sent == 1)
        assert(sent[1].kind == "conversation.context.compact.failed")
        assert(sent[1].body.error.code == "compaction_unsupported")
        assert(sent[1].body.error.message == "context compaction is not supported by ollama")
        assert(not sent[1].body.error.message:find("table: 0x", 1, true))
        assert(#_test.delivered() == 0)
        "#,
    )
    .exec()
    .expect("unsupported compaction failure");
}

#[test]
fn provider_adapter_keeps_expanded_requests_private_and_reports_generic_events() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local op = require("libs.compositors.provider")
        local empty_tools = nefor.json.decode("[]")
        local schema = nefor.json.decode([[{
          "type":"object","required":[],
          "properties":{"tags":{"type":"array","prefixItems":[]}}
        }]])
        local spec = op.spawn_spec("ollama", { "/bin/true" }, {
          selected_provider = function() return "ollama" end,
          translator = require("openai-provider").translator,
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
        assert(next(spec._internals.pending_requests()) == nil)
        "#,
    )
    .exec()
    .expect("drive private provider request lifecycle");
}

#[test]
fn provider_usage_compositor_preserves_generic_ledger_invariants() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local provider = require("libs.compositors.provider")
        local function options()
          return {
            selected_provider = function() return "meter" end,
            translator = require("openai-provider").translator,
            conversations = { context = function() return { messages = {} } end,
              watermark = function() return 0 end },
            usage = {
              exposures = {
                { usage_id = "meter/native", initial = { kind = "unknown" } },
                { usage_id = "meter/a", initial = { kind = "unknown" } },
                { usage_id = "meter/b", initial = { kind = "unknown" } },
              },
              subscription = {
                usage_id = "meter/native", request_kind = "meter.native.request",
                updated_kind = "meter.native.updated", error_kind = "meter.native.error",
                extract = function(snapshot)
                  return { kind = "subscription", remaining = snapshot.remaining }
                end,
              },
              contributions = {
                { usage_id = "meter/a", extension = "cost_a", currency = "USD",
                  event_kind = "meter.usage.a.recorded" },
                { usage_id = "meter/b", extension = "cost_b", byok_extension = "byok_b",
                  currency = "EUR", event_kind = "meter.usage.b.recorded" },
              },
            },
          }
        end

        local spec = provider.spawn_spec("meter", { "/bin/true" }, options())
        local function invoke(target, id)
          target.to_plugin({{ type = "event", from = "conversation-manager", body = {
            kind = "conversation.provider.invoke", approval_policy = "Default", provider = "meter",
            request_id = id, conversation_id = "c", watermark = 0 } }})
        end
        local function report(target, id, event, fields)
          local body = { kind = "meter.completion.event", request_id = id, event = event }
          for key, value in pairs(fields or {}) do body[key] = value end
          target.from_plugin({{ type = "event", from = "meter", body = body }})
        end
        local function charge(target, id, completion_id, extensions)
          invoke(target, id)
          report(target, id, "usage", { completion_id = completion_id, usage = { extensions = extensions } })
          report(target, id, "completed")
        end

        -- A provider hello remains independently observable when it cannot
        -- produce a model acknowledgement. Usage initialization may follow
        -- on ready and through the provider-native snapshot without consuming
        -- or standing in for that liveness event.
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.hello", name = "meter", version = "test" } }})
        local hello = _test.sent()
        assert(#hello == 1 and hello[1].kind == "meter.hello")
        assert(hello[1].body.name == "meter")
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.ready" } }})
        assert(#_test.sent() == 0)
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.native.updated", remaining = 84 } }})
        assert(spec._internals.accounts.reading("meter/native").remaining == 84)
        local change = _test.sent()
        assert(#change == 1 and change[1].kind == "account_usage.values")
        assert(#change[1].body.values == 1 and change[1].body.values[1].usage.remaining == 84)
        local readiness = require("libs.startup-readiness")._new {
          required_plugins = { "meter" }, required_tools = {},
        }
        readiness.observe(hello[1].body, false)
        assert(readiness.snapshot().ready)
        -- Exercise the actual generic completion-event shape emitted by the Rust
        -- provider: token facts and opaque extensions live under `usage`.
        invoke(spec, "r1")
        _test.delivered()
        _test.sent()
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.completion.event", event = "usage", request_id = "r1",
          completion_id = "same-completion", usage = { prompt_tokens = 11, completion_tokens = 7,
            extensions = { cost_a = 1e-7, cost_b = 2e-7, byok_b = false } } } }})
        assert(spec._internals.accounts.reading("meter/a").amount == "0.0000001")
        assert(spec._internals.accounts.reading("meter/b").amount == "0.0000002")
        local sent = _test.sent()
        local saw_a, saw_b, saw_context = false, false, false
        for _, event in ipairs(sent) do
          if event.kind == "meter.usage.a.recorded" then
            saw_a = event.body.amount == "0.0000001" and event.body.currency == "USD"
          elseif event.kind == "meter.usage.b.recorded" then
            saw_b = event.body.amount == "0.0000002" and event.body.currency == "EUR"
          elseif event.kind == "conversation.provider.context_usage" then
            saw_context = true
          end
        end
        assert(saw_a and saw_b and not saw_context)
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.completion.event", event = "completed", request_id = "r1",
          model = "one" } }})
        local completed = _test.sent()
        local measured = false
        for _, event in ipairs(completed) do
          if event.kind == "conversation.provider.context_usage" then
            measured = event.body.latest_response_usage.total_tokens == 18
              and event.body.model == "one" and event.body.conversation_id == "c"
          end
        end
        assert(measured)

        -- Generic usage is provisional until a successful response; failure
        -- and late terminals cannot publish it as completed occupancy.
        local occupancy_options = options()
        occupancy_options.usage = nil
        local occupancy = provider.spawn_spec("meter", { "/bin/true" }, occupancy_options)
        occupancy.to_plugin({{ type = "event", from = "conversation-manager", body = {
          kind = "conversation.provider.invoke", approval_policy = "Default", provider = "meter", model = "one",
          request_id = "failed-usage", conversation_id = "c", watermark = 0 } }})
        _test.delivered()
        _test.sent()
        for _, event in ipairs({
          { event = "usage", usage = { input_tokens = 900, output_tokens = 100 } },
          { event = "error", message = "failed response" },
          { event = "completed", usage = { total_tokens = 1000 } },
        }) do
          event.kind = "meter.completion.event"
          event.request_id = "failed-usage"
          occupancy.from_plugin({{ type = "event", from = "meter", body = event }})
          for _, emitted in ipairs(_test.sent()) do
            assert(emitted.kind ~= "conversation.provider.context_usage",
              "failed or stale generic usage must not become occupancy")
          end
        end

        -- A contradiction makes only its own total unknown, for the rest of the session.
        invoke(spec, "r2")
        report(spec, "r2", "usage", { completion_id = "same-completion",
          usage = { extensions = { cost_a = 0.5, cost_b = 2e-7, byok_b = false } } })
        assert(spec._internals.accounts.reading("meter/a").reason == "completion_id_conflict")
        charge(spec, "r3", "later-valid", { cost_a = 1, cost_b = 3e-7, byok_b = false })
        assert(spec._internals.accounts.reading("meter/a").kind == "unknown")
        assert(spec._internals.accounts.reading("meter/b").amount == "0.0000005")

        -- A query is answered with what is known; an unknown account is
        -- requested from the peer and published when it arrives.
        local function query(...)
          _test.sent(); _test.delivered()
          spec.to_plugin({{ type = "event", from = "nefor-tui", body = {
            kind = "account_usage.query", usage_ids = { ... } } }})
          return _test.sent(), _test.delivered()
        end
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.native.error", message = "not connected" } }})
        local answers, requests = query("meter/native", "meter/b", "other/total")
        assert(#requests == 1 and requests[1].kind == "meter.native.request" and #answers == 1)
        assert(#answers[1].body.values == 1 and answers[1].body.values[1].usage_id == "meter/b")
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.native.updated", remaining = 42 } }})
        answers = _test.sent()
        assert(#answers == 1 and answers[1].body.values[1].usage.remaining == 42)
        answers, requests = query("meter/native", "meter/b")
        assert(#requests == 0 and #answers == 1 and #answers[1].body.values == 2)
        answers, requests = query("other/total")
        assert(#requests == 0 and #answers == 0)
        spec.from_plugin({{ type = "event", from = "meter", body = {
          kind = "meter.native.error", message = "temporarily unavailable" } }})
        assert(_test.sent()[1].body.values[1].usage.reason == "temporarily unavailable")

        -- A stopped provider still answers: the account cannot be read.
        query("meter/native")
        spec.on_process_observation { kind = "exit", peer = "meter", outcome = { kind = "clean_exit" } }
        assert(_test.sent()[1].body.values[1].usage.reason == "provider_transport_lost")
        local deliver = nefor.engine.deliver
        nefor.engine.deliver = function() return nil, { code = "writer_closed", message = "stopped" } end
        answers = query("meter/native")
        assert(#answers == 1 and answers[1].body.values[1].usage.reason == "stopped")
        nefor.engine.deliver = deliver

        -- A resumed session counts its saved charges without publishing each one,
        -- and its next response adds to them.
        local function saved(id, amount, sender)
          return { origin = "step", historical = true, payload = nefor.json.encode {
            type = "event", from = sender or "meter", body = { kind = "meter.usage.a.recorded",
              usage_id = "meter/a", contribution_id = id, amount = amount, currency = "USD" } } }
        end
        local resumed = provider.spawn_spec("meter", { "/bin/true" }, options())
        for _, row in ipairs({ saved("one", "0.1"), saved("two", "0.2"), saved("one", "0.1"),
            saved("elsewhere", "9", "other") }) do resumed.fold_before_egress(row) end
        assert(#_test.sent() == 0)
        assert(resumed._internals.accounts.reading("meter/a").amount == "0.3")
        charge(resumed, "more", "three", { cost_a = 99.7000001, cost_b = 1, byok_b = false })
        assert(resumed._internals.accounts.reading("meter/a").amount == "100.0000001")

        -- Malformed durable data makes the total unknown and later valid records cannot heal it.
        local replayed = provider.spawn_spec("meter", { "/bin/true" }, options())
        replayed.fold_before_egress(saved("bad", "free"))
        replayed.fold_before_egress(saved("good", "0.5"))
        assert(replayed._internals.accounts.reading("meter/a").reason
          == "malformed_contribution_record")

        -- A late charge after cancellation still counts, but cannot account for B.
        local concurrent = provider.spawn_spec("meter", { "/bin/true" }, options())
        _test.delivered()
        for _, id in ipairs({ "A", "B" }) do
          invoke(concurrent, id)
          assert(_test.delivered()[1].body.request_id == id)
        end
        concurrent.to_plugin({{ type = "event", from = "conversation-manager", body = {
          kind = "conversation.provider.cancel", request_id = "A" } }})
        assert(_test.delivered()[1].kind == "meter.completion.cancel")
        report(concurrent, "A", "usage", { completion_id = "charge-A",
          usage = { extensions = { cost_a = 0.25, cost_b = 1, byok_b = false } } })
        assert(concurrent._internals.accounts.reading("meter/a").amount == "0.25")
        report(concurrent, "B", "completed", { model = "one" })
        local total = concurrent._internals.accounts.reading("meter/a")
        assert(total.kind == "unknown" and total.reason == "authoritative_usage_missing",
          "B completed without usage; got " .. total.kind .. " " .. tostring(total.amount or total.reason))

        -- Config errors are rejected while constructing the compositor.
        local invalid = options()
        invalid.usage.contributions[1].event_kind = nil
        local ok = pcall(provider.spawn_spec, "meter", { "/bin/true" }, invalid)
        assert(not ok)
        local duplicate_ledger = options()
        duplicate_ledger.usage.contributions[2].usage_id = "meter/a"
        ok = pcall(provider.spawn_spec, "meter", { "/bin/true" }, duplicate_ledger)
        assert(not ok)
        "#,
    )
    .exec()
    .expect("provider-owned usage fold");
}

#[test]
fn provider_adapter_keeps_newer_model_selection_pending_after_a_stale_ack() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(
        r#"
        local spec = require("libs.compositors.provider").spawn_spec(
          "openrouter", { "/bin/true" }, {
            selected_provider = function() return "openrouter" end,
            translator = require("openai-provider").translator,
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
        local op = require("libs.compositors.provider")
        local spec = op.spawn_spec("ollama", { "/bin/true" }, {
          selected_provider = function() return "ollama" end,
          translator = require("openai-provider").translator,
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
        assert(#_test.sent() == 0)
        assert(next(spec._internals.pending_requests()) == nil)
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
    engine_tbl.set("deliver", deliver_fn)?;
    let plugins_fn = lua.create_function(|lua, _: ()| {
        let arr: Table = lua.create_table()?;
        Ok(arr)
    })?;
    engine_tbl.set("plugins", plugins_fn)?;
    nefor.set("engine", engine_tbl)?;

    // plugins.spawn — no-op; tests drive to_plugin directly.
    let plugins_tbl = lua.create_table()?;
    let spawn_fn = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    plugins_tbl.set("spawn", spawn_fn)?;
    nefor.set("plugins", plugins_tbl)?;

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
    let plugin_lua = repo_root()
        .join("plugins")
        .join("openai-provider")
        .join("lua");
    let plugin_lua_str = plugin_lua.display().to_string();
    let chatgpt_lua = repo_root()
        .join("plugins")
        .join("chatgpt-provider")
        .join("lua");
    let chatgpt_lua_str = chatgpt_lua.display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example}/?.lua",
          "{example}/?/init.lua",
          "{plugin_lua}/?.lua",
          "{plugin_lua}/?/init.lua",
          "{chatgpt_lua}/?.lua",
          "{chatgpt_lua}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        -- examples/nefor-agent/provider.lua reaches the plugin lib via
        -- `require("openai-provider")`. The plugin's `lua/` parent is on
        -- package.path above so that resolves to
        -- plugins/openai-provider/lua/openai-provider/init.lua.
        NEFOR_CONFIG_DIR = "{example}"
        "#,
        example = example_str,
        lua_root = lua_root_str,
        plugin_lua = plugin_lua_str,
        chatgpt_lua = chatgpt_lua_str,
    );
    lua.load(&script).exec()
}

#[test]
fn provider_output_errors_and_capability_loss_release_exact_requests_once() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(r#"
      local spec = require("libs.compositors.provider").spawn_spec("owner", {"/bin/true"}, {
        selected_provider = function() return "owner" end,
        translator = require("openai-provider").translator,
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
      assert(next(spec._internals.pending_requests()) == nil)
      spec.from_plugin({{type="event", from="owner", body={
        kind="owner.completion.event", request_id="rejected-output", event="completed",
      }}})
      assert(#_test.sent() == 0, "stale success is inert")
      invoke("unknown")
      _test.delivered()
      local process = require("libs.compositors.provider").json_lines(spec)
      local fault = {type="event", from="engine", body={
        kind="engine.plugin_transport_failed", plugin="owner", phase="write", reason={kind="write_io"},
      }}
      process.receive_msg({origin="engine", payload=nefor.json.encode(fault)})
      process.receive_msg({origin="step", payload=nefor.json.encode(fault), historical=true})
      assert(#_test.sent() == 0, "bus rows cannot act as a process observation")
      _test.delivered()
      spec.on_process_observation {kind="transport_error",peer="owner",phase="write",reason={kind="write_io"}}
      assert(#_test.delivered() == 0, "transport fact must not use failed peer's pipe")
      sent = _test.sent()
      assert(#sent == 1 and sent[1].body.request_id == "unknown")
      assert(sent[1].body.error.outcome == "unknown")
      assert(next(spec._internals.pending_requests()) == nil)
      invoke("later")
      assert(spec._internals.pending_requests().later ~= nil)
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
      local spec = require("libs.compositors.provider").spawn_spec("owner", {"/bin/true"}, {
        selected_provider = function() return "owner" end,
        translator=require("chatgpt-provider").translator, tool_gate="tool-gate", conversations={
          context=function() return {messages={{role="user", content="context"}}, watermark=1} end,
          watermark=function() return 1 end,
          accepted_compaction=accepted_compaction,
        },
      })
      local process = require("libs.compositors.provider").json_lines(spec)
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
      local deliver = nefor.engine.deliver
      nefor.engine.deliver = function(peer,payload)
        if nefor.json.decode(payload).body.kind == "owner.model.set" then
          return nil, {code="writer_closed", message="model write refused"}
        end
        return deliver(peer,payload)
      end
      publish {kind="chat.model.set", provider="owner", model="model"}
      nefor.engine.deliver = deliver
      assert(spec._internals.pending_requests().completion)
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
      spec.on_process_observation {kind="transport_error",peer="owner",phase="write",reason={kind="write_io"}}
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
      assert(next(spec._internals.pending_requests())==nil)
      local before=#log
      spec.from_plugin({{type="event",from="owner",body={kind="owner.model.set_ack",model="model"}}})
      spec.from_plugin({{type="event",from="owner",body={kind="owner.completion.event",request_id="completion",event="completed"}}})
      spec.from_plugin({{type="event",from="owner",body={kind="owner.compaction.result",
        request_id="compact",model="model",model_context_artifact={items={{type="compaction",encrypted_content="late"}}}}}})
      assert(#log==before,"late acknowledgments are inert")
      spec.on_process_observation {kind="transport_error",peer="owner",phase="write",reason={kind="write_io"}}
      local function count(kind)
        local n=0
        for _,entry in ipairs(log) do if nefor.json.decode(entry.payload).body.kind==kind then n=n+1 end end
        return n
      end
      assert(count("chat.model.set_failed")==1 and count("conversation.context.compact.failed")==1,
        "duplicate scoped loss is inert")
      publish(pending("owner", "model", "scoped"), "conversation-manager")
      spec.on_process_observation {kind="transport_error",peer="owner",phase="write",reason={kind="write_io"}}
      assert(count("conversation.context.compact.failed")==2,"surviving queue loss settles compaction")
      publish {kind = "conversation.provider.invoke", approval_policy = "Default",provider="owner",request_id="later",conversation_id="lead",watermark=1}
      assert(spec._internals.pending_requests().later~=nil,"surviving provider accepts later work")
    "#).exec().expect("routed provider local failure observation");
}

#[test]
fn replaceable_compaction_uses_frozen_prefix_and_settles_once() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(r#"
      local accepted_compaction, pending = compaction_fixture()
      local prefix_seen
      package.preload["alternate-compactor"] = function()
        return {translator=function(name)
          local t = require("openai-provider").translator(name)
          t.compaction_capability = function() return {kind="supported"} end
          t.compact_context = function(input)
            prefix_seen = input.context.messages[1].content
            input.context.messages[1].content = "adapter mutation"
            return {kind=name..".compaction.request",request_id=input.request.request_id,
              conversation_id=input.request.conversation_id,model=input.request.model,messages=input.context.messages}
          end
          t.compaction_outcome = function(body, request)
            return {kind="completed",request_id=request.request_id,conversation_id=request.conversation_id,
              checkpoint={provider=name,model=request.model,format="alternate.scalar.v1",artifact="opaque scalar"},
              compatibility={provider=name,model=request.model,format="alternate.scalar.v1"}}
          end
          t.checkpoint_compatible = function(cp, provider, model)
            return cp.provider==provider and cp.model==model and cp.format=="alternate.scalar.v1"
          end
          t.kinds.compaction_result = name..".compaction.result"
          return t
        end}
      end
      local spec=require("libs.compositors.provider").spawn_spec("alternate",{"/bin/true"},{
        selected_provider = function() return "alternate" end,
        translator=require("alternate-compactor").translator,conversations={
          context=function() error("must not reread mutable head") end, accepted_compaction=accepted_compaction}})
      local context={messages={{role="user",content="frozen prefix"}}}
      local env={type="event",from="conversation-manager",body=pending("alternate", "m", "r", context)}
      spec.to_plugin({env,env})
      assert(prefix_seen=="frozen prefix" and context.messages[1].content=="frozen prefix")
      assert(#_test.delivered()==1,"duplicate pending must not dispatch")
      local terminal={type="event",from="alternate",body={kind="alternate.compaction.result",model="m",model_context_artifact="opaque scalar"}}
      terminal.body.request_id="wrong"
      spec.from_plugin({terminal})
      assert(#_test.sent()==0,"wrong request must not settle")
      terminal.body.request_id="r"
      spec.from_plugin({terminal,terminal})
      local sent=_test.sent()
      assert(#sent==1)
      assert(sent[1].kind=="conversation.context.compact.complete")
      assert(sent[1].body.checkpoint.artifact=="opaque scalar")
      assert(sent[1].body.epoch_id=="epoch" and sent[1].body.history_id[1]==1)
      spec.to_plugin({env})
      assert(#_test.delivered()==0,"duplicate accepted request after settlement is inert")
    "#).exec().expect("alternate opaque compactor settlement");
}

#[test]
fn compaction_cancellation_targets_only_the_matching_request_and_late_terminal_is_inert() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    install_compaction_fixture(&lua);
    lua.load(r#"
      local accepted_compaction, pending = compaction_fixture()
      local spec=require("libs.compositors.provider").spawn_spec("chatgpt",{"/bin/true"},{
        selected_provider = function() return "chatgpt" end,
        translator=require("chatgpt-provider").translator,tool_gate="gate",conversations={context=function() error("no reread") end, accepted_compaction=accepted_compaction}})
      local env={type="event",from="conversation-manager",body=pending("chatgpt", "m", "cancel")}
      spec.to_plugin({env})
      assert(#_test.delivered()==1)
      spec.to_plugin({{type="event",from="consumer",body={kind="conversation.context.compact.cancel",
        conversation_id="foreign",request_id="cancel"}}})
      assert(#_test.sent()==0 and #_test.delivered()==0)
      spec.to_plugin({{type="event",from="consumer",body={kind="conversation.context.compact.cancel",
        conversation_id="lead",request_id="cancel"}}})
      local sent=_test.sent(); local delivered=_test.delivered()
      assert(#sent==1 and sent[1].body.error.code=="compaction_interrupted")
      assert(#delivered==1 and delivered[1].kind=="chatgpt.compaction.cancel" and delivered[1].body.request_id=="cancel")
      spec.from_plugin({{type="event",from="chatgpt",body={kind="chatgpt.compaction.result",
        request_id="cancel",model="m",model_context_artifact={items={{type="compaction",encrypted_content="late"}}}}}})
      assert(#_test.sent()==0)
    "#).exec().expect("correlated cancellation and replay safety");
}

#[test]
fn adapter_preparation_waits_for_observed_regular_capacity_without_polling() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(r#"
      local op=require("libs.compositors.provider")
      local opts={selected_provider=function() return "chatgpt" end,translator=require("chatgpt-provider").translator,tool_gate="gate",conversations={context=function() return {} end}}
      local spec=op.spawn_spec("chatgpt",{"/bin/true"},opts)
      local input={provider="chatgpt",model="m",policy={soft_percent=60,step_percent=10,hard_percent=90}}
      local function prepare(target, id)
        input.kind, input.request_id = "conversation.compaction.prepare.request", id
        target.to_plugin({{type="event",from="mag",body=input}})
        for _,e in ipairs(_test.sent()) do
          if e.kind=="conversation.compaction.prepared" and e.body.request_id==id then return e.body.outcome end
        end
      end
      assert(prepare(spec, "first")==nil and prepare(spec, "second")==nil, "nothing is guessed before the list arrives")
      local delivered=_test.delivered()
      assert(#delivered==1 and delivered[1].kind=="chatgpt.models.list_requested")
      spec.from_plugin({{type="event",from="chatgpt",body={kind="chatgpt.models.listed",models={"m","bad"},
        context_windows={m=123456},max_context_windows={bad=999999,m=999999}}}})
      local ready={}
      for _,e in ipairs(_test.sent()) do
        if e.kind=="conversation.compaction.prepared" then ready[e.body.request_id]=e.body.outcome end
      end
      for _,id in ipairs({"first","second"}) do
        assert(ready[id].kind=="Ready" and ready[id].regular_window==123456 and ready[id].capability.kind=="supported")
      end
      assert(prepare(spec, "known").regular_window==123456)
      input.model="bad"
      assert(prepare(spec, "missing").error.code=="compaction_capacity_missing")
      assert(#_test.delivered()==0)
      local unsupported=op.spawn_spec("openai",{"/bin/true"},{selected_provider=function() return "openai" end,translator=require("openai-provider").translator,conversations={context=function() return {} end}})
      input.provider="openai"
      assert(prepare(unsupported, "thresholds").error.code=="compaction_unsupported")
      input.policy=nil
      assert(prepare(unsupported, "disabled").capability.kind=="unsupported")
      assert(#_test.delivered()==0)
    "#).exec().expect("metadata preparation without guessed capacity or polling");
}

#[test]
fn example_openai_command_encodes_a_custom_policy_once() {
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(
        r#"
      local command = require("runtime.provider-command")
      local p = {name="custom",base_url="http://local",model="m",extra_args={"--future","v"},
        transport_retry={max_attempts=1,max_rounds=2,backoff_multiplier = 2, initial_delay_ms =0,max_delay_ms=0,
          round_cooldown_ms=9,jitter_bps=0,response_headers_timeout_ms=30}}
      local argv = command.openai("/bin/provider", p)
      assert(#argv == 11 and argv[6] == "--model" and argv[8] == "--future")
      assert(argv[10] == "--retry-policy")
      assert(nefor.json.decode(argv[11]).round_cooldown_ms == 9)
      p.transport_retry = nil
      assert(not pcall(command.openai, "/bin/provider", p))
    "#,
    )
    .exec()
    .expect("example agent explicit retry command wiring");
}

#[test]
fn canonical_retry_reports_only_pending_current_requests() {
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(
        r#"
      local spec = require("libs.compositors.provider").spawn_spec("native", {"/bin/true"}, {
        selected_provider = function() return "native" end,
        translator = require("openai-provider").translator,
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
        assert(spec._internals.pending_requests().live)
      end
      -- ChatGPT's separate retry vocabulary has no transport-round phase;
      -- preserve its canonical reporting without inventing a native safe toast.
      spec.from_plugin({{type="event",from="native",body={kind="native.completion.event",
        request_id="live",event="retry",attempt=1,delay_ms=100,message="provider-specific"}}})
      local other_retry = _test.sent()
      assert(#other_retry == 1 and other_retry[1].body.kind == "conversation.provider.event.reported")
      spec.to_plugin({{type="event",from="conversation-manager",body={
        kind="conversation.provider.cancel",request_id="live"}}})
      assert(spec._internals.pending_requests().live == nil)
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

#[test]
fn provider_retry_wire_events_log_failure_diagnostics() {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");
    lua.load(r#"
      local warnings = {}
      nefor.log.warn = function(message, fields)
        warnings[#warnings + 1] = { message = message, fields = fields }
      end
      local provider = require("libs.compositors.provider")
      local function exercise(lib, name, canonical, expected_kind)
        local spec = provider.spawn_spec(name, { "/bin/true" }, {
          translator = require(lib).translator, tool_gate = "gate", selected_provider = function() return name end, conversations = {
            context = function() return { messages = {}, watermark = 1 } end,
            watermark = function() return 1 end,
          },
        })
        local function emit(body)
          spec.from_plugin({{ type = "event", from = name, body = body }})
        end
        emit(canonical)
        assert(#warnings == 0, "unmatched retry must not log")
        spec.to_plugin({{ type = "event", from = "conversation-manager", body = {
          kind = "conversation.provider.invoke", approval_policy = "Default", provider = name,
          request_id = canonical.request_id, conversation_id = "conversation", watermark = 1,
        }}})
        assert(#_test.delivered() == 1, "fixture must register a live request")
        _test.sent()
        emit(canonical)
        assert(#warnings == 1 and warnings[1].message == "provider: failed attempt")
        local fields = warnings[1].fields
        local expected = { provider = name, request_id = canonical.request_id,
          attempt = canonical.attempt, status = canonical.status, failure_kind = expected_kind,
          error = canonical.failure_message }
        for key, value in pairs(expected) do assert(fields[key] == value, key) end
        for key, value in pairs(fields) do assert(expected[key] == value, key) end
        local sent = _test.sent()
        assert(#sent == 1 and sent[1].kind == "conversation.provider.event.reported")
        local report = sent[1].body
        assert(report.event == canonical.event and report.retry == canonical.retry)
        assert(report.request_id == canonical.request_id and report.attempt == canonical.attempt)
        assert((report.failure_kind or report.category) == expected_kind)
        assert(report.failure_message == canonical.failure_message and report.status == canonical.status)
        warnings = {}
      end
      exercise("openai-provider", "compatible", {
        kind = "compatible.completion.event", request_id = "completion", event = "retry",
        attempt = 1, phase = "attempt", delay_ms = 250, status = 503, category = "server",
        message = "server HTTP 503; round 1/2 attempt 1/3; next round 1 attempt 2 in 250ms",
        failure_message = "HTTP 503 Service Unavailable",
      }, "server")
      exercise("chatgpt-provider", "chatgpt", {
        kind = "chatgpt.completion.event", request_id = "completion", event = "retry_decision",
        attempt = 1, retry = true, retry_reason = "retryable_provisional_failure",
        failure_kind = "endpoint", delay_ms = 250, status = 503,
        error = "stream error: HTTP 503: untrusted upstream text",
        failure_message = "HTTP 503 Service Unavailable",
      }, "endpoint")
      exercise("chatgpt-provider", "chatgpt", {
        kind = "chatgpt.completion.event", request_id = "completion", event = "retry_decision",
        attempt = 2, retry = false, retry_reason = "elapsed_budget_exhausted",
        failure_kind = "recovery_timeout", delay_ms = 0,
        error = "stream error: recovery timed out", failure_message = "recovery timed out",
      }, "recovery_timeout")
    "#).exec().expect("both provider translators and compositor retry diagnostics");
}
