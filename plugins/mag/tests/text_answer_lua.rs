use mlua::{Lua, LuaSerdeExt, Table};
use std::path::PathBuf;

fn harness() -> Lua {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    let json = lua.create_table().unwrap();
    json.set(
        "decode",
        lua.create_function(|lua, source: String| {
            let value: serde_json::Value =
                serde_json::from_str(&source).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })
        .unwrap(),
    )
    .unwrap();
    json.set(
        "mark_array",
        lua.create_function(|lua, entries: Table| {
            entries.set_metatable(Some(lua.array_metatable()));
            Ok(entries)
        })
        .unwrap(),
    )
    .unwrap();
    nefor.set("json", json).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let package: Table = lua.globals().get("package").unwrap();
    let current: String = package.get("path").unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel");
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
    lua
}

#[test]
fn zero_tool_model_turn_returns_provider_error_for_unexpected_call() {
    let lua = harness();
    let json: Table = lua
        .globals()
        .get::<Table>("nefor")
        .unwrap()
        .get("json")
        .unwrap();
    json.set(
        "encode",
        lua.create_function(|lua, value: mlua::Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })
        .unwrap(),
    )
    .unwrap();
    json.set("null", lua.null()).unwrap();
    json.set(
        "is_array",
        lua.create_function(|lua, value: Table| {
            Ok(value
                .metatable()
                .is_some_and(|meta| meta == lua.array_metatable()))
        })
        .unwrap(),
    )
    .unwrap();
    let build: mlua::Function = lua
        .load(include_str!("support/stock_turn.lua"))
        .eval()
        .unwrap();
    lua.globals().set("stock_build", build).unwrap();
    lua.load(include_str!("support/canonical_conversation.lua"))
        .exec()
        .unwrap();
    lua.load(r#"
      local root = package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../examples/nefor-agent"
      package.path = root .. "/?.lua;" .. root .. "/?/init.lua;"
        .. root .. "/../../plugins/openai-provider/lua/?.lua;"
        .. root .. "/../../plugins/openai-provider/lua/?/init.lua;" .. package.path
      local step = canonical_stock_install(stock_build, {}, "openai-provider")
      local absent = { present = false, value = "" }
      local rows = step("mag", { kind = "mag.model_turn", run_id = "test", node_id = "model",
        firing_id = "one", context = { scope = "fixture/run", session_id = "test" }, params = {
          provider = "mock-provider", model = "mock", tools = nefor.json.mark_array({}),
          live_report = false, model_profile = absent, reasoning_effort = absent,
          tool_approval_policy = { constructor = "Default" },
          compaction_policy = { constructor = "Disabled", value = nefor.json.decode("null") },
        }, input = { constructor = "Left", value = "answer normally" } })
      local request
      for _, row in ipairs(rows) do
        assert(not row.done)
        if row.event.body.kind == "conversation.provider.invoke.request" then
          assert(not request and #row.delivered == 1)
          request = row.event.body
          assert(row.delivered[1].request_id == request.request_id)
        end
      end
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
        if row.done then
          assert(failed and not terminal and row.done.body.firing_id == "one")
          assert(row.done.body.output.wire == "nefor.llm.TurnOutput")
          terminal = row.done.body.output.value
        end
      end
      assert(terminal.constructor == "Finished" and terminal.value.constructor == "Error")
      local err = terminal.value.value
      assert(err.last_output == nefor.json.decode("null"))
      assert(err.reason.constructor == "ProviderError")
      assert(err.reason.value.message:find("unexpected external tool: echo", 1, true))
    "#).exec().unwrap();
}

#[test]
fn text_answer_consumes_multiline_terminal_text_without_schema_or_correction() {
    harness().load(r#"
      local factory = require("factories.llm")
      -- This test is not about compaction: the actor's policy is explicitly
      -- Disabled, and the provider boundary gets the kernel tests' inert
      -- transport for the canonical receipts every request waits for.
      local transport = dofile(package.searchpath("kinds", package.path):match("^(.*)/")
        .. "/../../../../tests/lua/mag-kernel/async_compaction_fixture.lua").disabled()
      local emitted = {}
      local actor = assert(factory.construct("direct", {
        provider = "mock-provider", tools = {}, output_type = "text-answer-tag",
        tool_approval_policy = { constructor = "Default" },
        compaction_policy = { constructor = "Disabled" },
        error_type = "agent-error-tag", provider_error_type = "provider-error-tag"
      }, function(message) emitted[#emitted + 1] = message end,
        { compaction = transport.facet,
          conversation = { id = "direct:conversation", turn_id = "direct:turn", emit = function(_) end } }))
      transport.wrap(actor)
      actor.deliver({ messages = {{ tag = "generic-provider.ProviderOut", message = {
        messages = {{ role = "user", content = "answer normally" }}
      }}}})
      local invocation = emitted[#emitted]
      local request = invocation.request
      assert(request.output_schema == nil)
      actor.deliver({ kind = "reply", ref = invocation.ref,
        result = { text = "first line\nsecond line" } })
      local terminal = emitted[#emitted - 1]
      assert(terminal.kind == "nefor.agent.Result")
      assert(terminal.semantic_type_id == nil)
      assert(terminal.constructor_id == nil)
      assert(terminal.value.constructor == "Ok")
      assert(terminal.value.value == "first line\nsecond line")
      assert(#emitted == 4, "direct text must not start a correction round")
    "#).exec().unwrap();
}
