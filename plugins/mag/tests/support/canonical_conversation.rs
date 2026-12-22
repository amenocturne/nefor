use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};
use std::path::PathBuf;

pub(crate) fn install(lua: &Lua) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package: Table = lua.globals().get("package").unwrap();
    let current: String = package.get("path").unwrap();
    package.set("path", format!("{0}/examples/nefor-agent/?.lua;{0}/lua/?.lua;{0}/lua/?/init.lua;{0}/plugins/openai-provider/lua/?.lua;{0}/plugins/openai-provider/lua/?/init.lua;{0}/plugins/chatgpt-provider/lua/?.lua;{0}/plugins/chatgpt-provider/lua/?/init.lua;{current}", root.display())).unwrap();
    let receive: mlua::Function = lua
        .load(
            r#"
            local actor = require("runtime.mag-nudges")
            local reply
            local receive = actor.new(function(body)
              assert(not reply, "multiple replies to one firing")
              reply = {from=actor.name, body=body}
            end)
            return function(body)
              reply = nil
              receive(body)
              return reply
            end
        "#,
        )
        .eval()
        .unwrap();
    lua.set_named_registry_value("nudges", receive).unwrap();
    // The config's frame check always admits here: these tests do not exercise
    // the engine's frame size limit.
    let check_frame = lua
        .create_function(|_, _payload: String| Ok((Some(true), None::<mlua::Table>)))
        .unwrap();
    let log_error = lua
        .create_function(|_, (message, fields): (String, LuaValue)| {
            eprintln!("{message}: {fields:#?}");
            Ok(())
        })
        .unwrap();
    lua.load(include_str!("canonical_conversation.lua"))
        .call::<()>((check_frame, log_error))
        .unwrap();
}

pub(crate) fn handle(lua: &Lua, body: &Map<String, Value>, translator: &str) -> Value {
    let f: mlua::Function = lua.globals().get("canonical_test_handle").unwrap();
    let output: LuaValue = f
        .call(("mag", lua.to_value(body).unwrap(), translator))
        .unwrap();
    lua.from_value(output).unwrap()
}

pub(crate) fn nudges(lua: &Lua, body: &Map<String, Value>) -> Option<Value> {
    if !matches!(
        body["kind"].as_str(),
        Some("graph.node.nudges" | "graph.node.completion_nudges" | "graph.node.cancel")
    ) {
        return None;
    }
    let receive: mlua::Function = lua.named_registry_value("nudges").unwrap();
    let reply: LuaValue = receive.call(lua.to_value(body).unwrap()).unwrap();
    if body["kind"] == "graph.node.cancel" {
        assert!(reply.is_nil());
        return None;
    }
    let reply: Value = lua.from_value(reply).unwrap();
    assert_eq!(reply["body"]["kind"], "graph.node.done");
    for key in ["run_id", "node_id", "firing_id"] {
        assert_eq!(reply["body"][key], body[key]);
    }
    Some(reply)
}
