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
