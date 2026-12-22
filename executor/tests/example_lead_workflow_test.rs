//! Unit tests for `examples/nefor-agent/lead-workflow/init.lua`. Mirrors the harness
//! pattern in `example_agentic_workflow_test.rs` /
//! `example_agent_reasoner_test.rs`: install a stub `nefor.*` surface,
//! then load the Lua test driver at `examples/nefor-agent/lead_workflow_test.lua`.

use std::path::PathBuf;
use std::sync::Mutex;

use mlua::{Function, Lua, Table, Value};

mod support;

use support::ScopedEnvVar;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn example_dir() -> PathBuf {
    repo_root().join("examples/nefor-agent")
}

fn lua_dir() -> PathBuf {
    repo_root().join("lua")
}

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn example_lead_workflow_full() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _data_dir = ScopedEnvVar::set(&ENV_LOCK, "NEFOR_DATA_DIR", tempdir.path());

    let lua = Lua::new();
    install_stub_nefor(&lua).expect("install nefor stub");
    set_package_path(&lua).expect("set package.path");

    let test_path = repo_root().join("tests/lua/lead-workflow/workflow_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", test_path.display()));

    if let Err(e) = lua
        .load(&src)
        .set_name(test_path.display().to_string())
        .exec()
    {
        panic!("lead_workflow_test.lua failed:\n{e}");
    }
}

#[test]
fn workspace_manifest_initialization_uses_native_no_clobber() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let tempdir = tempfile::tempdir().unwrap();
    let root = tempdir.path();
    let workspace = root.join("session/mag/lead");
    let manifest = workspace.join("mag.toml");
    let lua = Lua::new();
    install_stub_nefor(&lua).unwrap();
    set_package_path(&lua).unwrap();
    lua.globals().set("root", root.to_str().unwrap()).unwrap();
    lua.globals()
        .set("ws", workspace.to_str().unwrap())
        .unwrap();
    lua.load(
        r#"
        os.execute = function() error("workspace initialization must not execute a shell") end
        io.popen = os.execute
        store = assert(require("libs.mag-workspace").new { sessions_root = root })
        assert(store.write_file(ws, "nested/test.mag", "artifact(1)"))
        "#,
    )
    .exec()
    .unwrap();
    assert!(fs::symlink_metadata(&manifest).unwrap().is_file());
    assert_eq!(fs::read(&manifest).unwrap(), b"version = 1\n");
    assert_eq!(
        fs::read(workspace.join("nested/test.mag")).unwrap(),
        b"artifact(1)"
    );

    fs::write(&manifest, b"authored bytes\n").unwrap();
    lua.load(
        r#"
        assert(store.ensure_project(ws) == ws)
        -- Exercise a collision at the exclusive operation, not just the existence check.
        assert(not nefor.fs.create_file(ws .. "/mag.toml", "replacement").ok)
        "#,
    )
    .exec()
    .unwrap();
    assert_eq!(fs::read(&manifest).unwrap(), b"authored bytes\n");
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);

    fs::remove_file(&manifest).unwrap();
    fs::create_dir(&manifest).unwrap();
    lua.load("assert(store.ensure_project(ws) == ws)")
        .exec()
        .unwrap();
    assert!(manifest.is_dir());
    fs::remove_dir(&manifest).unwrap();

    let target = root.join("authored.toml");
    fs::write(&target, b"linked bytes\n").unwrap();
    symlink(&target, &manifest).unwrap();
    lua.load("assert(store.ensure_project(ws) == ws)")
        .exec()
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"linked bytes\n");
    fs::remove_file(&target).unwrap();
    lua.load(
        r#"
        local path, err = store.ensure_project(ws)
        assert(path == nil and err:find("failed to initialize project manifest: " .. ws .. "/mag.toml: ", 1, true) == 1)
        "#,
    )
    .exec()
    .unwrap();
    assert_eq!(fs::read_link(&manifest).unwrap(), target);
    assert!(!target.exists());
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);
}

fn install_stub_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;

    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;

    // nefor.fs — lead-workflow's `compute_data_root` + plan-file mkdir
    // call into this binding. We snapshot NEFOR_DATA_DIR from the env
    // (the harness sets it per test if needed; otherwise the default
    // /var/empty path safely no-ops disk writes the test doesn't assert).
    let data_dir = std::env::var("NEFOR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/empty/lead-workflow-test"));
    nefor_lua_executor::lua::bindings::install_fs(
        lua,
        &nefor,
        nefor_lua_executor::paths::DataDir::new(data_dir),
    )?;

    let log_tbl = lua.create_table()?;
    let no_op: Function = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    log_tbl.set("info", no_op.clone())?;
    log_tbl.set("warn", no_op.clone())?;
    log_tbl.set("error", no_op.clone())?;
    log_tbl.set("debug", no_op.clone())?;
    nefor.set("log", log_tbl)?;

    let bus_tbl = lua.create_table()?;
    let bus_registry = lua.create_table()?;
    lua.globals().set("_bus_handlers", bus_registry)?;
    let on_event = lua.create_function(|lua, args: mlua::Variadic<Value>| {
        let kind = match args.first() {
            Some(Value::String(s)) => s.to_str()?.to_owned(),
            _ => {
                return Err(mlua::Error::runtime(
                    "stub bus.on_event: kind must be string",
                ));
            }
        };
        let handler: Function = match args.get(1) {
            Some(Value::Function(f)) => f.clone(),
            _ => {
                return Err(mlua::Error::runtime(
                    "stub bus.on_event: handler must be function",
                ));
            }
        };
        let registry: Table = lua.globals().get("_bus_handlers")?;
        let list: Table = match registry.get::<Value>(kind.as_str())? {
            Value::Table(t) => t,
            _ => {
                let t = lua.create_table()?;
                registry.set(kind.as_str(), t.clone())?;
                t
            }
        };
        let len = list.len()?;
        list.set(len + 1, handler)?;
        Ok(())
    })?;
    bus_tbl.set("on_event", on_event)?;
    nefor.set("bus", bus_tbl)?;

    let engine_tbl = lua.create_table()?;
    let calls_tbl = lua.create_table()?;
    lua.globals().set("_engine_calls", calls_tbl)?;
    let plugin_list = lua.create_table()?;
    lua.globals().set("_engine_plugins", plugin_list)?;
    let send_fn = lua.create_function(|lua, args: mlua::Variadic<Value>| {
        let payload = match args.first() {
            Some(Value::String(s)) => s.to_str()?.to_owned(),
            _ => return Ok(()),
        };
        let target = match args.get(1) {
            Some(Value::String(s)) => Some(s.to_str()?.to_owned()),
            _ => None,
        };
        let calls: Table = lua.globals().get("_engine_calls")?;
        let entry = lua.create_table()?;
        entry.set("payload", lua.create_string(&payload)?)?;
        match target {
            Some(t) => entry.set("target", lua.create_string(&t)?)?,
            None => entry.set("target", Value::Nil)?,
        }
        let n = calls.len()?;
        calls.set(n + 1, entry)?;
        Ok(())
    })?;
    engine_tbl.set("send", send_fn)?;
    let now_fn = lua.create_function(|_, _: ()| Ok("2026-05-08T00:00:00.000Z".to_owned()))?;
    engine_tbl.set("now", now_fn)?;
    let plugins_fn = lua.create_function(|lua, _: ()| {
        let arr: Table = match lua.globals().get::<Value>("_engine_plugins")? {
            Value::Table(t) => t,
            _ => lua.create_table()?,
        };
        Ok(arr)
    })?;
    engine_tbl.set("plugins", plugins_fn)?;
    let exit_fn = lua.create_function(|_, _: mlua::Variadic<Value>| Ok(()))?;
    engine_tbl.set("exit", exit_fn)?;
    nefor.set("engine", engine_tbl)?;

    lua.globals().set("nefor", nefor)?;

    let test_tbl = lua.create_table()?;
    let test_calls = lua.create_function(|lua, _: ()| {
        let calls: Table = lua.globals().get("_engine_calls")?;
        Ok(calls)
    })?;
    test_tbl.set("calls", test_calls)?;
    let calls_clear = lua.create_function(|lua, _: ()| {
        let fresh = lua.create_table()?;
        lua.globals().set("_engine_calls", fresh)?;
        Ok(())
    })?;
    test_tbl.set("calls_clear", calls_clear)?;
    let set_plugins = lua.create_function(|lua, names: Table| {
        lua.globals().set("_engine_plugins", names)?;
        Ok(())
    })?;
    test_tbl.set("set_plugins", set_plugins)?;
    lua.globals().set("_test", test_tbl)?;
    Ok(())
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let example = example_dir();
    let example_str = example.display().to_string();
    let lua_root = lua_dir();
    let lua_root_str = lua_root.display().to_string();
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
        example = example_str,
        lua_root = lua_root_str,
    );
    lua.load(&script).exec()?;
    lua.globals()
        .set("_mag_checkout", mag_checkout::root().display().to_string())
        .unwrap();
    lua.globals()
        .set("_repo_root", repo_root().display().to_string())
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
