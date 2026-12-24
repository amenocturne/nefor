//! The tools of `libs.web-tools`, over a client that is a plain table.

use std::path::PathBuf;

use mlua::{Lua, Table};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

fn lua_with_tools() -> Lua {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor");
    // Source-emitted results are recorded so tests can read what reached the bus.
    lua.load(
        r#"
        _G.emitted = {}
        local function no_op() end
        nefor.log = { info = no_op, warn = no_op, error = no_op, debug = no_op }
        nefor.engine = {
          now = function() return 0 end,
          send = function(payload)
            local decoded = nefor.json.decode(payload)
            emitted[#emitted + 1] = decoded
          end,
        }
        function _G.last_result(id)
          for index = #emitted, 1, -1 do
            local envelope = emitted[index]
            if envelope.body.kind == "tool.result" and envelope.body.id == id then
              return envelope.body, envelope.from
            end
          end
        end
        "#,
    )
    .exec()
    .expect("install engine recorder");

    let root = repo_root();
    let shared = root.join("lua");
    let tool_gate = root.join("plugins/tool-gate/lua");
    lua.load(format!(
        r#"
        package.path = table.concat({{
          "{tool_gate}/?.lua", "{tool_gate}/?/init.lua",
          "{shared}/?.lua", "{shared}/?/init.lua",
          package.path,
        }}, ";")
        "#,
        tool_gate = tool_gate.display(),
        shared = shared.display(),
    ))
    .exec()
    .expect("set package.path");
    lua.load(
        r#"
        -- What the client was asked, in order: { name, request, reply, cancelled }.
        _G.asked = {}
        local client = setmetatable({}, { __index = function(_, name)
          return function(_, request, reply)
            local call = { name = name, request = request, reply = reply }
            asked[#asked + 1] = call
            return { cancel = function() call.cancelled = true end }
          end
        end })
        _G.source = require("libs.web-tools").source("chatgpt", client)
        "#,
    )
    .exec()
    .expect("define the tools");
    lua
}

#[test]
fn advertises_six_routed_read_tools_with_closed_schemas_and_content_results() {
    let lua = lua_with_tools();
    lua.load(
        r#"
        local tools = source.advertisement("tool-gate").tools
        local display = require("nefor.tool_display")
        assert(#tools == 6)
        local expected = {
          web_search = true, web_open = true, web_click = true,
          web_find = true, web_image_search = true, web_screenshot = true,
        }
        for _, tool in ipairs(tools) do
          assert(expected[tool.name], "unexpected tool " .. tostring(tool.name))
          expected[tool.name] = nil
          assert(tool.access == nil)
          assert(tool.execution.kind == "routed" and tool.execution.provider == nil)
          assert(tool.parameters.type == "object")
          assert(tool.parameters.additionalProperties == false)
          assert(type(tool.parameters.required) == "table")
          assert(tool.display.result.kind == "content")
          assert(tool.display.result.text == nil)
          assert(tool.display.lifecycle == "delayed")
          assert(tool.description:find("use regular Markdown links with URLs returned by these tools", 1, true))
          assert(tool.description:find("Raw OpenAI citation markers are not rendered in this interface", 1, true))
          assert(tool.description:find("do not use them as citations", 1, true))
          assert(tool.description:find("Keep opaque source IDs for tool navigation", 1, true))
          assert(display.validate(tool.display))
        end
        assert(next(expected) == nil)
        local projected = {}
        for _, tool in ipairs(tools) do
          projected[tool.name] = assert(display.project(tool.display, ({
            web_search = { query = "lua" },
            web_open = { url = "turn0search0" },
            web_click = { url = "turn0open0", link = 4 },
            web_find = { url = "turn0open0", pattern = "needle" },
            web_image_search = { query = "moon" },
            web_screenshot = { url = "turn0pdf0", page = 0 },
          })[tool.name], nil, false))
        end
        assert(projected.web_search.label == "web search" and projected.web_search.primary == "lua")
        assert(projected.web_open.label == "web open page" and projected.web_open.primary == "turn0search0")
        assert(projected.web_click.label == "web click" and projected.web_click.primary == "turn0open0 link 4")
        assert(projected.web_find.label == "web find" and projected.web_find.primary == "“needle” in turn0open0")
        assert(projected.web_image_search.label == "web image search" and projected.web_image_search.primary == "moon")
        assert(projected.web_screenshot.label == "web screenshot" and projected.web_screenshot.primary == "turn0pdf0 page 0")
        assert(tools[6].parameters.properties.page.description:find("Zero%-indexed"))
        assert(tools[6].description:find("web_open", 1, true))
        assert(tools[6].description:find("provider-issued PDF reference", 1, true))
        assert(tools[6].display.expanded.fields[2].label == "page (zero-indexed)")
        "#,
    )
    .exec()
    .expect("validate routed descriptors");
}

#[test]
fn a_call_asks_the_client_with_the_model_and_the_conversation_of_its_agent() {
    let lua = lua_with_tools();
    lua.load(
        r#"
        local cases = {
          { "web_search", { query = "lua", recency_days = 7, domains = nefor.json.decode('["lua.org"]') } },
          { "web_image_search", { query = "moon" } },
          { "web_open", { url = "turn0search0", line = 12 } },
          { "web_click", { url = "turn0open0", link = 4 } },
          { "web_find", { url = "turn0open0", pattern = "needle" } },
          { "web_screenshot", { url = "turn0pdf0", page = 0 } },
        }
        for index, case in ipairs(cases) do
          assert(source.receive {
            kind = "chatgpt-web.tool.invoke", id = "gate-" .. index, name = case[1], args = case[2],
            model = "gpt-test", invocation = {
              provider = "chatgpt", model = "gpt-test", session_id = "session-1",
              conversation_id = "actor-conversation", root_conversation_id = "lead",
            },
          })
          local call = asked[index]
          assert(call.name == case[1])
          assert(call.request.model == "gpt-test" and call.request.conversation == "actor-conversation")
          for key, value in pairs(case[2]) do assert(call.request[key] == value) end
        end
        "#,
    )
    .exec()
    .expect("ask the client");
}

#[test]
fn a_call_that_makes_no_sense_never_reaches_the_client() {
    let lua = lua_with_tools();
    lua.load(
        r#"
        local invalid = {
          { "web_search", {}, "web_search: missing required argument `query`" },
          { "web_search", { query = "ok", extra = true },
            "web_search: unknown argument `extra`; accepted arguments: query, domains, recency_days" },
          { "web_open", { url = "x", foo = 1 },
            "web_open: unknown argument `foo`; accepted arguments: url, line" },
          { "web_open", { url = "x", line = -1 }, "web_open: argument `line` must be at least 0, got -1" },
          { "web_click", { url = "x" }, "web_click: missing required argument `link`" },
          { "web_click", { url = "x", link = 1.5 }, "web_click: argument `link` must be an integer, got number" },
          { "web_find", { url = "x", pattern = "" },
            "web_find: argument `pattern` must be at least 1 character long" },
          { "web_screenshot", { url = "x", page = -1 },
            "web_screenshot: argument `page` must be at least 0, got -1" },
          { "web_search", { query = "ok", domains = { "" } },
            "web_search: argument `domains[0]` must be at least 1 character long" },
        }
        for index, case in ipairs(invalid) do
          local id = "bad-" .. index
          source.receive { kind = "chatgpt-web.tool.invoke", id = id, name = case[1], args = case[2] }
          local result, from = last_result(id)
          assert(from == "chatgpt-web")
          assert(result.error == case[3], "expected " .. case[3] .. ", got " .. tostring(result.error))
        end
        source.receive { kind = "chatgpt-web.tool.invoke", id = "unknown", name = "weather", args = {} }
        assert(last_result("unknown").error == "unknown tool `weather`; available tools: "
          .. "web_search, web_open, web_click, web_find, web_image_search, web_screenshot")
        source.receive { kind = "chatgpt-web.tool.invoke", id = "wrong-provider", name = "web_search",
          args = { query = "test" }, invocation = { provider = "openrouter", model = "other-model" } }
        assert(last_result("wrong-provider").error
          == "web_search works only with the models of `chatgpt`, and this agent has one of `openrouter`")
        assert(#asked == 0, "none of them is a question for the client")
        "#,
    )
    .exec()
    .expect("validate malformed arguments");
}

#[test]
fn a_call_gets_what_the_client_found_and_what_went_wrong() {
    let lua = lua_with_tools();
    lua.load(
        r#"
        local function call(id)
          source.receive { kind = "chatgpt-web.tool.invoke", id = id, name = "web_search", args = { query = "lua" } }
          return asked[#asked]
        end
        call("found").reply { kind = "completed", text = "", encrypted_output = "opaque",
          results = nefor.json.decode('[{"type":"future_result","future":{"x":1}}]') }
        local found, from = last_result("found")
        assert(from == "chatgpt-web" and found.error == nil)
        assert(found.output.text == "" and found.output.results[1].future.x == 1)
        assert(found.provider_state.encrypted_output == "opaque")

        call("both").reply({ kind = "failed", text = "Internal Error", encrypted_output = "state" },
          { code = "failed", message = "web screenshot failed" })
        local both = last_result("both")
        assert(both.error == "web screenshot failed" and both.output.text == "Internal Error")
        assert(both.provider_state.encrypted_output == "state")

        call("failed").reply(nil, { code = "failed", message = "HTTP 403" })
        local failed = last_result("failed")
        assert(failed.error == "HTTP 403" and failed.output == nil and failed.provider_state == nil)

        local cancelled = call("cancelled")
        local cancel = { kind = "chatgpt-web.tool.cancel", id = "cancelled" }
        assert(source.receive(cancel) and cancelled.cancelled)
        assert(not source.receive(cancel), "a call is not cancelled twice")
        cancelled.reply(nil, { code = "cancelled", message = "cancelled" })
        assert(last_result("cancelled").error == "web request cancelled")
        "#,
    )
    .exec()
    .expect("settle calls");
}

#[test]
fn large_web_result_uses_generic_gate_persistence_with_retrievable_full_payload() {
    let temp = tempfile::tempdir().expect("tempdir");
    let lua = lua_with_tools();
    let nefor: Table = lua.globals().get("nefor").expect("nefor table");
    nefor_lua_executor::lua::bindings::install_fs(
        &lua,
        &nefor,
        nefor_lua_executor::paths::DataDir::new(temp.path().into()),
    )
    .expect("install fs");
    let (callback_tx, _callback_rx) = tokio::sync::mpsc::unbounded_channel();
    nefor_lua_executor::lua::bindings::install_process(&lua, &nefor, callback_tx)
        .expect("install process");
    let engine: Table = nefor.get("engine").expect("engine table");
    nefor_lua_executor::lua::bindings::install_exec(&lua, &engine).expect("install exec");

    let rewritten: Table = lua
        .load(
            r#"
            source.receive { kind = "chatgpt-web.tool.invoke", id = "gate-large", name = "web_search",
              args = { query = "lua" } }
            asked[1].reply { text = "exact text", results = {
              { type = "future_result", opaque = string.rep("Z", 60000) },
            } }
            local result = assert(last_result("gate-large"))
            result.name = "web_search"
            local persisted, path = require("tool-gate").maybe_dump_output(result, "conversation")
            return { summary = persisted.output, output_path = persisted.output_path, path = path }
            "#,
        )
        .eval()
        .expect("persist web output");
    let path: String = rewritten.get("path").expect("dump path");
    let output_path: String = rewritten.get("output_path").expect("output path");
    let summary: String = rewritten.get("summary").expect("summary");
    assert_eq!(path, output_path);
    assert!(summary.contains("Output written to"));
    assert!(summary.contains(&path));

    let full = std::fs::read_to_string(&path).expect("read full persisted output");
    let decoded: serde_json::Value = serde_json::from_str(&full).expect("persisted JSON");
    assert_eq!(decoded["text"], "exact text");
    assert_eq!(
        decoded["results"][0]["opaque"].as_str().map(str::len),
        Some(60_000)
    );
}
