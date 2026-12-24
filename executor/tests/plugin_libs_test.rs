//! Exercises the shipped Lua widgets without a terminal.

use std::path::Path;

use mlua::Lua;

fn run(file: &str) -> mlua::Result<()> {
    let lua = Lua::new();
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor)?;
    lua.globals().set("nefor", nefor)?;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lua_root = root.join("lua").display().to_string();
    let example_root = root.join("examples/nefor-agent").display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example_root}/?.lua",
          "{example_root}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        "#
    );
    lua.load(&script).exec()?;

    let path = root.join("tests/lua").join(file);
    lua.load(path.as_path()).exec()
}

#[test]
fn nefor_tui_widget_tests() -> mlua::Result<()> {
    run("nefor-tui/widget_test.lua")
}

#[test]
fn nefor_tui_primitives() -> mlua::Result<()> {
    run("tui/primitives_test.lua")
}
