#![cfg(unix)]

use std::path::Path;
use std::process::Command;

fn compile_module(destination: &Path) {
    let compiler = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let mut command = Command::new(compiler);
    command.arg("-shared").arg("-fPIC");
    if cfg!(target_os = "macos") {
        command.args(["-undefined", "dynamic_lookup"]);
    }
    let output = command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native_module.c"))
        .arg("-o")
        .arg(destination)
        .output()
        .expect("compile independent native module");
    assert!(
        output.status.success(),
        "native fixture compilation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn composition_loads_independent_native_module_through_standard_lua_loaders() {
    let root = tempfile::tempdir().expect("temporary composition");
    let config = root.path().join("config");
    let modules = root.path().join("composition-selected-modules");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&modules).unwrap();
    let library = modules.join("external_fixture.so");
    compile_module(&library);
    std::fs::write(
        config.join("init.lua"),
        r#"
            assert(type(debug) == "table" and type(debug.getinfo) == "function")
            assert(_VERSION == "Lua 5.4")
            assert(type(nefor.engine.refuse_sync_processes) == "function")
            local root = assert(os.getenv("NATIVE_FIXTURE_ROOT"))
            package.cpath = root .. "/?.so"
            package.path = ""
            local module = require("external_fixture")
            assert(module.value == "independent native module")
            assert(require("external_fixture") == module)
            local open = assert(package.loadlib(root .. "/external_fixture.so", "luaopen_external_fixture"))
            assert(open().value == module.value)
            local missing, reason = package.loadlib(root .. "/absent.so", "luaopen_absent")
            assert(missing == nil and type(reason) == "string")
            print("native module contract passed")
            nefor.engine.exit(0)
        "#,
    )
    .unwrap();
    let output =
        Command::new(Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("nefor"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .arg("run")
            .env("NATIVE_FIXTURE_ROOT", &modules)
            .env_remove("NEFOR_LOG_STDERR")
            .env_remove("NEFOR_LOG_FILE")
            .output()
            .expect("run engine with independent composition");
    assert!(
        output.status.success(),
        "native module composition failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("native module contract passed"));
}

#[test]
fn sync_process_refusal_is_opt_in_and_pre_effect() {
    use std::time::{Duration, Instant};

    let engine = Path::new(env!("CARGO_BIN_EXE_nefor-engine"))
        .canonicalize()
        .unwrap();
    let executor = engine.with_file_name("nefor-lua-executor");
    for mode in ["guarded", "compatibility"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        if mode == "guarded" {
            compile_module(&root.join("external_fixture.so"));
        }
        std::fs::write(
            root.join("init.lua"),
            include_str!("fixtures/sync_process_refusal.lua"),
        )
        .unwrap();
        let mut child = Command::new(&engine)
            .arg(&executor)
            .arg("--private-executor-child-v1")
            .arg(nefor_launch::version::PRIVATE_REVISION)
            .arg(&engine)
            .arg(&root)
            .arg(&root)
            .arg("--")
            .arg(mode)
            .arg(&root)
            .env("NEFOR_DATA_DIR", &root)
            .env("NEFOR_LOG_STDERR", "1")
            .spawn()
            .expect("run the engine with the executor");
        let deadline = Instant::now() + Duration::from_secs(8);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
                panic!("{mode}: the config did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "{mode}: {status}");
        let refused = if mode == "guarded" {
            ["boot", "live"]
        } else {
            ["compat-boot", "live"]
        };
        for phase in refused {
            for binding in ["exec", "execute", "popen"] {
                assert!(!root.join(format!("{phase}-{binding}")).exists());
            }
        }
    }
}
