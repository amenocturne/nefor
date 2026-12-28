use std::path::PathBuf;

use mlua::{Lua, LuaSerdeExt};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn example_mag_kernel_run_tool() {
    run_lua_test("examples/nefor-agent/tests/lua/nodes/run_tool_test.lua");
}

#[test]
fn a_bug_in_the_code_of_a_node_fails_its_run() {
    run_lua_test("examples/nefor-agent/tests/lua/nodes/node_bug_test.lua");
}

#[test]
fn example_mag_kernel_creator_ceiling() {
    run_lua_test("lua/libs/mag-workspace/tests/creator_ceiling_test.lua");
}

fn run_lua_test(rel_path: &str) {
    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let test_path = repo_root().join(rel_path);
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", test_path.display()));

    if let Err(e) = lua
        .load(&src)
        .set_name(test_path.display().to_string())
        .exec()
    {
        panic!("{rel_path} failed:\n{e}");
    }
}

fn install_stub_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;
    nefor.get::<mlua::Table>("json")?.set("null", lua.null())?;
    lua.globals().set("_repo_root", repo_root())?;
    lua.globals().set("nefor", nefor)?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let lua_root = repo_root().join("lua");
    let lua_root = lua_root.display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    let script = format!(
        r#"
        package.path = table.concat({{
          "{example_root}/?/init.lua",
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        "#,
        lua_root = lua_root,
    );
    lua.load(&script).exec()
}

#[test]
fn example_mag_kernel_compaction_policy() {
    run_lua_test("lua/nefor/tests/compaction_policy_test.lua");
}
