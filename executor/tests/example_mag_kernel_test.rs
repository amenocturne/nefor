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
fn example_mag_kernel_generation_selection() {
    run_lua_test("tests/lua/mag-kernel/llm_test.lua");
}

#[test]
fn example_mag_kernel_provider_round_metadata() {
    run_lua_test("tests/lua/mag-kernel/provider_round_metadata_test.lua");
}

#[test]
fn example_mag_kernel_structured_output() {
    run_lua_test("tests/lua/mag-kernel/structured_output_test.lua");
}

#[test]
fn example_mag_kernel_tool_primitives() {
    run_lua_test("tests/lua/mag-kernel/tools_test.lua");
}

#[test]
fn example_mag_kernel_adapter() {
    run_lua_test("tests/lua/mag-kernel/adapter_test.lua");
}

#[test]
fn example_mag_kernel_run_tool() {
    run_lua_test("tests/lua/mag-kernel/run_tool_test.lua");
}

#[test]
fn example_mag_kernel_creator_ceiling() {
    run_lua_test("tests/lua/mag-kernel/creator_ceiling_test.lua");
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
    run_lua_test("tests/lua/mag-kernel/compaction_policy_test.lua");
}

#[test]
fn example_mag_kernel_authored_compaction_cancel() {
    run_lua_test("tests/lua/mag-kernel/compaction_authored_cancel_test.lua");
}

#[test]
fn example_mag_kernel_tool_truncation_parity() {
    run_lua_test("tests/lua/mag-kernel/tool_truncation_parity_test.lua");
}

#[test]
fn example_mag_kernel_inspector_refresh() {
    run_lua_test("tests/lua/mag-kernel/inspector_refresh_test.lua");
}

#[test]
fn example_mag_kernel_compaction_boundary() {
    run_lua_test("tests/lua/mag-kernel/compaction_boundary_test.lua");
}
