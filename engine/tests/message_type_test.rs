use std::path::Path;

use mlua::Lua;

#[test]
fn message_type_constructor_and_keyed_receiver() -> mlua::Result<()> {
    let lua = Lua::new();
    let lua_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lua");
    let package: mlua::Table = lua.globals().get("package")?;
    package.set("path", format!("{}/?.lua", lua_root.display()))?;
    lua.load(include_str!("../../tests/lua/nefor/message_type_test.lua"))
        .set_name("tests/lua/nefor/message_type_test.lua")
        .exec()
}

#[test]
fn typed_actor_dispatch_over_core_runtime() -> mlua::Result<()> {
    let lua = Lua::new();
    let lua_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lua");
    let package: mlua::Table = lua.globals().get("package")?;
    package.set("path", format!("{}/?.lua", lua_root.display()))?;
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor)?;
    lua.globals().set("nefor", nefor)?;
    lua.load(include_str!("../../tests/lua/nefor/actor_test.lua"))
        .set_name("tests/lua/nefor/actor_test.lua")
        .exec()
}

#[test]
fn utf8_prefix_cuts_on_character_boundaries() -> mlua::Result<()> {
    let lua = Lua::new();
    let lua_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lua");
    let package: mlua::Table = lua.globals().get("package")?;
    package.set("path", format!("{}/?.lua", lua_root.display()))?;
    lua.load(include_str!("../../tests/lua/nefor/utf8_prefix_test.lua"))
        .set_name("tests/lua/nefor/utf8_prefix_test.lua")
        .exec()
}
