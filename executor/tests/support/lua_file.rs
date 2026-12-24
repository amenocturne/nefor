//! Runs a Lua test file in a Lua state of its own.

use std::path::PathBuf;

use mlua::Lua;

#[path = "../../../tests/mag_checkout.rs"]
pub(crate) mod mag_checkout;

/// `file` is a path in `tests/lua`. The file finds the libraries and the example
/// config, `nefor.json`, `nefor.fs` with an empty data folder, and an engine
/// that does nothing: it puts in whatever it wants to see.
pub(crate) fn run(file: &str) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the executor is in the repository")
        .to_path_buf();
    let data = tempfile::tempdir().expect("tempdir");

    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
    nefor_lua_executor::lua::bindings::install_fs(
        &lua,
        &nefor,
        nefor_lua_executor::paths::DataDir::new(data.path().to_path_buf()),
    )
    .unwrap();
    let globals = lua.globals();
    globals.set("nefor", nefor).unwrap();
    globals
        .set("_repo_root", root.display().to_string())
        .unwrap();
    globals
        .set("_mag_checkout", mag_checkout::root().display().to_string())
        .unwrap();
    lua.load(
        r#"
        package.path = table.concat({
          _repo_root .. "/examples/nefor-agent/?.lua", _repo_root .. "/examples/nefor-agent/?/init.lua",
          _repo_root .. "/lua/?.lua", _repo_root .. "/lua/?/init.lua", package.path,
        }, ";")
        local function ignore() end
        nefor.log = { debug = ignore, info = ignore, warn = ignore, error = ignore }
        nefor.engine = { send = ignore, now = function() return "2026-05-04T00:00:00.000Z" end }
        "#,
    )
    .exec()
    .unwrap();

    let path = root.join("tests/lua").join(file);
    let source = std::fs::read_to_string(&path).unwrap();
    if let Err(error) = lua
        .load(&source)
        .set_name(format!("@{}", path.display()))
        .exec()
    {
        panic!("{error}");
    }
}
