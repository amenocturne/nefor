//! What the Lua of the plugins for models does when their program starts, fails and ends.

use mlua::Lua;

#[test]
fn openai_plugin_lifecycle() -> mlua::Result<()> {
    Lua::new()
        .load(include_str!("../../plugins/openai/tests/lifecycle.lua"))
        .set_name("plugins/openai/tests/lifecycle.lua")
        .call(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
}

#[test]
fn chatgpt_plugin_lifecycle() -> mlua::Result<()> {
    Lua::new()
        .load(include_str!("../../plugins/chatgpt/tests/lifecycle.lua"))
        .set_name("plugins/chatgpt/tests/lifecycle.lua")
        .call(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
}

#[test]
fn mock_plugin_lifecycle() -> mlua::Result<()> {
    Lua::new()
        .load(include_str!("../../plugins/mock/tests/lifecycle.lua"))
        .set_name("plugins/mock/tests/lifecycle.lua")
        .call(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
}
