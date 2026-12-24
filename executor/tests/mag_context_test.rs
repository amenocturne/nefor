//! Tests for `lua/libs/mag-context`. Assertions live in `tests/lua/mag-context/`;
//! this harness provides the engine JSON binding, a scratch directory, and
//! `package.path`.

use std::path::PathBuf;

use mlua::{Lua, LuaSerdeExt};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn public_modules_and_toolsets_render_from_configured_files() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json");
    lua.globals().set("nefor", nefor).expect("set nefor");
    let scratch = tempfile::tempdir().expect("scratch directory");
    lua.globals()
        .set("_scratch", scratch.path().display().to_string())
        .expect("set scratch");
    let lua_root = repo_root().join("lua").display().to_string();
    lua.load(format!(
        r#"package.path = "{lua_root}/?.lua;{lua_root}/?/init.lua;" .. package.path"#
    ))
    .exec()
    .expect("set package.path");
    run(&lua, "render_test.lua");
}

/// The selection test replaces `nefor` with its own mock-provider host stubs.
#[test]
fn worker_first_request_carries_mag_context_only_when_selected() {
    let lua = Lua::new();
    let root = repo_root().display().to_string();
    let lua_root = format!("{root}/lua");
    let example = format!("{root}/examples/nefor-agent");
    let nefor = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
    nefor
        .get::<mlua::Table>("json")
        .unwrap()
        .set("null", lua.null())
        .unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    lua.globals()
        .set("_mag_checkout", mag_checkout::root().display().to_string())
        .unwrap();
    lua.globals()
        .set("_repo_root", root)
        .expect("set repo root");
    lua.load(format!(
        r#"package.path = "{lua_root}/?.lua;{lua_root}/?/init.lua;{example}/?.lua;{example}/?/init.lua;" .. package.path"#
    ))
    .exec()
    .expect("set package.path");
    run(&lua, "selection_test.lua");
}

fn run(lua: &Lua, name: &str) {
    let path = repo_root().join("tests/lua/mag-context").join(name);
    let source =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    if let Err(error) = lua
        .load(&source)
        .set_name(path.display().to_string())
        .exec()
    {
        panic!("{name} failed:\n{error}");
    }
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
