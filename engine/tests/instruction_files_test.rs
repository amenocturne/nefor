//! Unit tests for `lua/libs/instruction-files` — the generic instruction-file
//! discovery / reminder mechanism. The assertions live in
//! `tests/lua/instruction-files/discover_test.lua`; this harness installs the
//! host filesystem bindings and wires `package.path` to the shared Lua tree.

use std::path::PathBuf;

use mlua::{Function, Lua, Value};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn instruction_files_discovery() {
    let lua = Lua::new();
    let data = tempfile::tempdir().expect("data directory");
    install_test_nefor(
        &lua,
        nefor_lua_executor::paths::DataDir::new(data.path().into()),
    )
    .expect("install nefor fixture");
    set_package_path(&lua).expect("set package.path");

    let test_path = repo_root().join("tests/lua/instruction-files/discover_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", test_path.display()));

    if let Err(e) = lua
        .load(&src)
        .set_name(test_path.display().to_string())
        .exec()
    {
        panic!("instruction_files discover_test.lua failed:\n{e}");
    }
}

fn install_test_nefor(lua: &Lua, data_dir: nefor_lua_executor::paths::DataDir) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;
    nefor_lua_executor::lua::bindings::install_fs(lua, &nefor, data_dir)?;

    let log_tbl = lua.create_table()?;
    let no_op: Function = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    log_tbl.set("info", no_op.clone())?;
    log_tbl.set("warn", no_op.clone())?;
    log_tbl.set("error", no_op.clone())?;
    log_tbl.set("debug", no_op)?;
    nefor.set("log", log_tbl)?;

    lua.globals().set("nefor", nefor)?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let root = repo_root();
    let example = root.join("examples/nefor-agent").display().to_string();
    let lua_root = root.join("lua").display().to_string();
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example}/?.lua",
          "{example}/?/init.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        "#,
    );
    lua.load(&script).exec()
}
