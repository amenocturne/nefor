//! Exercise the embedded shell factory and the config process actor with JSON transport.

use std::path::PathBuf;

use mlua::{Function, Lua, LuaSerdeExt, Value, Variadic};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root resolves")
}

fn harness() -> Lua {
    let lua = Lua::new();

    // Install the host surfaces exercised by the factory contract tests.
    let nefor = lua.create_table().expect("nefor table");
    let log: Function = lua
        .create_function(|_, _: Variadic<Value>| Ok(()))
        .expect("log stub");
    nefor.set("log", log).expect("set log");
    let json = lua.create_table().expect("json table");
    let encode = lua
        .create_function(|lua, value: Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })
        .expect("json.encode");
    json.set("encode", encode).expect("set json.encode");
    let decode = lua
        .create_function(|lua, source: String| {
            let value: serde_json::Value =
                serde_json::from_str(&source).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })
        .expect("json.decode");
    json.set("decode", decode).expect("set json.decode");
    nefor.set("json", json).expect("set json");
    lua.globals().set("nefor", nefor).expect("set nefor");

    let kernel_dir = repo_root().join("plugins/mag/lua/mag-kernel");
    let package: mlua::Table = lua.globals().get("package").expect("package");
    let current: String = package.get("path").expect("package.path");
    package
        .set(
            "path",
            format!(
                "{k}/?.lua;{k}/?/init.lua;{lua}/?.lua;{lua}/?/init.lua;{config}/?.lua;{current}",
                config = repo_root().join("examples/nefor-agent").display(),
                k = kernel_dir.display(),
                lua = repo_root().join("lua").display()
            ),
        )
        .expect("set package.path");

    lua
}

#[test]
fn mag_kernel_process_factories() {
    harness()
        .load(include_str!(
            "../../../tests/lua/mag-kernel/process_test.lua"
        ))
        .set_name("process_test.lua")
        .exec()
        .unwrap();
}

#[test]
fn mag_model_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_model_test.lua"))
        .set_name("mag_model_test.lua")
        .exec()
        .unwrap();
}

#[test]
fn mag_process_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_process_test.lua"))
        .set_name("mag_process_test.lua")
        .exec()
        .unwrap();
}
