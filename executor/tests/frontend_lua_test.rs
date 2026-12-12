//! Runs the standalone frontend Lua checks under `tests/lua/frontend/`.
//!
//! Each file installs its own `nefor`/`tui` stubs and resolves modules from
//! the repository root it receives as `arg[1]`, the way `lua <file> <root>`
//! would run it, but on the executor's Lua 5.4.

use std::path::PathBuf;

use mlua::Lua;

#[test]
fn example_agent_mag_pin_matches_the_locked_mag_commit() {
    let packages = include_str!("../../examples/nefor-agent/config/packages.lua");
    let lua = Lua::new();
    let configure = lua.load(packages).eval::<mlua::Function>().unwrap();
    let configured: mlua::Table = configure.call(lua.create_table().unwrap()).unwrap();
    let mag: mlua::Table = configured.get("mag").unwrap();
    let pin: mlua::Table = mag.get("pin").unwrap();
    assert_eq!(pin.get::<String>("kind").unwrap(), "commit");

    let lock = include_str!("../../Cargo.lock");
    let mag_package = lock
        .split("[[package]]")
        .find(|package| package.lines().any(|line| line.trim() == "name = \"mag\""))
        .expect("Cargo.lock contains the mag package");
    let source = mag_package
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("source = \"git+")?
                .strip_suffix('"')
        })
        .expect("locked mag package comes from the MAG Git repository");
    let commit = source
        .split_once('#')
        .expect("locked MAG source includes its resolved commit")
        .1;

    assert_eq!(
        pin.get::<String>("value").unwrap(),
        commit,
        "example MAG pin must match Cargo.lock"
    );
}

#[test]
fn example_agent_declares_the_workspace_engine_version() {
    let init = include_str!("../../examples/nefor-agent/init.lua");
    let declaration = concat!(
        "local compatible_engine = \"",
        env!("CARGO_PKG_VERSION"),
        "\""
    );
    assert!(init.lines().any(|line| line == declaration));
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root is one level above executor")
        .to_path_buf()
}

fn run_frontend_lua(name: &str) {
    let root = repo_root();
    let path = root.join("tests/lua/frontend").join(name);
    let source =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let lua = Lua::new();
    let arg = lua.create_table().expect("arg table");
    arg.set(0, path.display().to_string()).expect("arg[0]");
    arg.set(1, root.display().to_string()).expect("arg[1]");
    lua.globals().set("arg", arg).expect("set arg");
    if let Err(error) = lua
        .load(&source)
        .set_name(format!("@{}", path.display()))
        .exec()
    {
        panic!("tests/lua/frontend/{name} failed:\n{error}");
    }
}

macro_rules! frontend_lua_tests {
    ($($test:ident => $file:literal,)+) => {
        $(
            #[test]
            fn $test() {
                run_frontend_lua($file);
            }
        )+
    };
}

frontend_lua_tests! {
    actor => "actor_test.lua",
    chat_reducer => "chat_reducer_test.lua",
    cold_open => "cold_open_test.lua",
    connector => "connector_test.lua",
    example => "example_test.lua",
    graph_result_reopen => "graph_result_reopen_test.lua",
    input_boundary => "input_boundary_test.lua",
    private_switch => "private_switch_test.lua",
    recorded_notices => "recorded_notices_test.lua",
    retry_notice => "retry_notice_test.lua",
    shutdown => "shutdown_test.lua",
    switch => "switch_test.lua",
    terminal_ready => "terminal_ready_test.lua",
}

#[test]
fn every_frontend_lua_file_has_a_test() {
    let dir = repo_root().join("tests/lua/frontend");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .expect("read tests/lua/frontend")
        .map(|entry| entry.expect("dir entry").file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".lua"))
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "actor_test.lua",
            "chat_reducer_test.lua",
            "cold_open_test.lua",
            "connector_test.lua",
            "example_test.lua",
            "graph_result_reopen_test.lua",
            "input_boundary_test.lua",
            "private_switch_test.lua",
            "recorded_notices_test.lua",
            "retry_notice_test.lua",
            "shutdown_test.lua",
            "switch_test.lua",
            "terminal_ready_test.lua",
        ],
        "add a test above for each frontend Lua file"
    );
}
