use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};
use std::path::PathBuf;

pub(crate) fn install(lua: &Lua) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package: Table = lua.globals().get("package").unwrap();
    let current: String = package.get("path").unwrap();
    package.set("path", format!("{0}/lua/?.lua;{0}/lua/?/init.lua;{0}/plugins/openai-provider/lua/?.lua;{0}/plugins/openai-provider/lua/?/init.lua;{0}/plugins/chatgpt-provider/lua/?.lua;{0}/plugins/chatgpt-provider/lua/?/init.lua;{current}", root.display())).unwrap();
    lua.load(include_str!("canonical_conversation.lua"))
        .exec()
        .unwrap();
}

pub(crate) fn handle(lua: &Lua, body: &Map<String, Value>, translator: &str) -> Value {
    let f: mlua::Function = lua.globals().get("canonical_test_handle").unwrap();
    let output: LuaValue = f
        .call(("mag", lua.to_value(body).unwrap(), translator))
        .unwrap();
    lua.from_value(output).unwrap()
}
