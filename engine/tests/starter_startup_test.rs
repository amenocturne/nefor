//! Contracts for the shared startup parser and the readiness library.

use std::path::PathBuf;

use mlua::Lua;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

fn run_lua_test(lua: &Lua, path: &std::path::Path) {
    let src =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    if let Err(e) = lua.load(&src).set_name(path.display().to_string()).exec() {
        panic!("{} failed:\n{e}", path.display());
    }
}

#[test]
fn starter_startup_parser_and_mode_application() {
    let lua = Lua::new();
    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let script = format!(
        r#"package.path = table.concat({{
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    );
    lua.load(&script).exec().expect("set package.path");

    run_lua_test(&lua, &root.join("tests/lua/nefor-agent/startup_test.lua"));
    run_lua_test(
        &lua,
        &root.join("tests/lua/nefor-agent/startup_readiness_test.lua"),
    );

    let init = std::fs::read_to_string(root.join("examples/nefor-agent/init.lua"))
        .expect("read starter init");
    assert!(
        !init.contains("state-tracking") && !init.contains("state_tracking"),
        "starter composition must not import or spawn personal state tracking"
    );
    assert!(
        !root.join("lua/libs/state-tracking").exists(),
        "personal state-tracking library must not ship in the shared Lua tree"
    );
}
