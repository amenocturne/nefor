use std::path::PathBuf;

use mlua::{Function, Lua, Value, Variadic};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root resolves")
}

pub(super) fn harness() -> Lua {
    let lua = Lua::new();

    // Install the host surfaces exercised by the factory contract tests.
    let nefor = lua.create_table().expect("nefor table");
    let log: Function = lua
        .create_function(|_, _: Variadic<Value>| Ok(()))
        .expect("log stub");
    nefor.set("log", log).expect("set log");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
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
