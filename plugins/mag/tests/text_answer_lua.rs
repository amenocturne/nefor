use mlua::{Lua, LuaSerdeExt, Table};
use std::path::PathBuf;

fn harness() -> Lua {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let package: Table = lua.globals().get("package").unwrap();
    let current: String = package.get("path").unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent");
    let shared = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lua");
    package
        .set(
            "path",
            format!(
                "{0}/?.lua;{0}/?/init.lua;{1}/?.lua;{1}/?/init.lua;{current}",
                root.display(),
                shared.display()
            ),
        )
        .unwrap();
    lua.globals().set("root", root).unwrap();
    lua
}

fn first_request() -> Lua {
    let lua = harness();
    lua.globals()
        .get::<Table>("nefor")
        .unwrap()
        .get::<Table>("json")
        .unwrap()
        .set("null", lua.null())
        .unwrap();
    let build: mlua::Function = lua
        .load(include_str!("../../../tests/lua/mag-kernel/stock_turn.lua"))
        .eval()
        .unwrap();
    lua.globals().set("stock_build", build).unwrap();
    lua.load(include_str!(
        "../../../tests/lua/mag-kernel/canonical_conversation.lua"
    ))
    .exec()
    .unwrap();
    lua.load(
        r#"
      package.path = root .. "/?.lua;" .. root .. "/?/init.lua;" .. package.path
      step = canonical_stock_install(stock_build, {}, "table")
      local absent = { present = false, value = "" }
      local rows = step("mag", { kind = "mag.model_turn", run_id = "test", node_id = "model",
        firing_id = "one", context = { scope = "fixture/run", session_id = "test" }, params = {
          provider = "mock-provider", model = "mock", tools = nefor.json.mark_array({}),
          live_report = false, model_profile = absent, reasoning_effort = absent,
          tool_approval_policy = { constructor = "Default" },
          compaction_policy = { constructor = "Disabled", value = nefor.json.decode("null") },
        }, input = { constructor = "Left", value = "answer normally" } })
      request = nil
      for _, row in ipairs(rows) do
        assert(not row.to_mag)
        if row.event.body.kind == "conversation.provider.invoke.request" then
          assert(not request and #row.delivered == 1)
          request = row.event.body
          assert(row.delivered[1].request_id == request.request_id)
        end
      end
      assert(request.output_schema == nil)
    "#,
    )
    .exec()
    .unwrap();
    lua
}

#[test]
fn zero_tool_model_turn_returns_provider_error_for_unexpected_call() {
    first_request()
        .load(
            r#"
      local terminal, failed
      for _, row in ipairs(step("conversation-manager", { kind = "conversation.provider.event",
        event = "completed", provider = request.provider, conversation_id = request.conversation_id,
        request_id = request.request_id, result = { finish_reason = "tool_calls",
          tool_calls = {{ id = "c1", name = "echo", arguments = {} }} } })) do
        local body = row.event.body
        assert(body.kind ~= "conversation.provider.invoke.request")
        if body.kind == "conversation.fact.recorded" and body.event.kind == "turn_failed" then
          assert(not failed)
          failed = true
        end
        if row.to_mag then
          assert(failed and not terminal and row.to_mag[1].body.firing_id == "one")
          assert(row.to_mag[1].body.output.wire == "nefor.llm.TurnOutput")
          terminal = row.to_mag[1].body.output.value
        end
      end
      assert(terminal.constructor == "Finished" and terminal.value.constructor == "Error")
      local err = terminal.value.value
      assert(err.last_output == nefor.json.decode("null"))
      assert(err.reason.constructor == "ProviderError")
      assert(err.reason.value.message:find("unexpected external tool: echo", 1, true))
    "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn text_answer_consumes_multiline_terminal_text_without_schema_or_correction() {
    first_request()
        .load(
            r#"
      local answer = "first line\nsecond line"
      local terminal
      for _, row in ipairs(step("conversation-manager", { kind = "conversation.provider.event",
        event = "completed", provider = request.provider, conversation_id = request.conversation_id,
        request_id = request.request_id, result = { text = answer } })) do
        assert(row.event.body.kind ~= "conversation.provider.invoke.request")
        if row.to_mag then
          assert(not terminal and row.to_mag[1].body.firing_id == "one")
          terminal = row.to_mag[1].body.output.value
        end
      end
      assert(terminal.constructor == "Finished" and terminal.value.constructor == "Ok")
      assert(terminal.value.value == answer)
    "#,
        )
        .exec()
        .unwrap();
}
