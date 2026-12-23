//! Unit tests for `lua/core/actor.lua`.

use std::path::PathBuf;

use mlua::Lua;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

fn lua_dir() -> PathBuf {
    repo_root().join("lua")
}

fn install_mocks(lua: &Lua) -> mlua::Result<()> {
    let nefor_tbl = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor_tbl)?;
    let log = lua.create_table()?;
    log.set("warn", lua.create_function(|_, _: ()| Ok(()))?)?;
    nefor_tbl.set("log", log)?;
    lua.globals().set("nefor", nefor_tbl)
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let lua_root = lua_dir().display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        "#
    );
    lua.load(&script).exec()
}

#[test]
fn core_actor_tests() {
    let lua = Lua::new();
    install_mocks(&lua).expect("install mocks");
    set_package_path(&lua).expect("set package.path");

    let test_file = repo_root()
        .join("tests")
        .join("lua")
        .join("core")
        .join("actor_test.lua");
    let src = std::fs::read_to_string(&test_file)
        .unwrap_or_else(|e| panic!("read {}: {e}", test_file.display()));
    if let Err(e) = lua
        .load(&src)
        .set_name(test_file.display().to_string())
        .exec()
    {
        panic!("actor_test.lua failed:\n{e}");
    }
}

#[test]
fn listen_collects_the_whole_prefix_before_live_delivery() {
    let lua = Lua::new();
    install_mocks(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.load(include_str!("../../tests/lua/core/listen_test.lua"))
        .exec()
        .unwrap();
}
