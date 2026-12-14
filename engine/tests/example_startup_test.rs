//! Contracts for the shared startup parser and the readiness library.

use std::path::PathBuf;

use mlua::Lua;

#[path = "support/example_wrapper.rs"]
mod example_wrapper;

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

#[path = "../../wrapper/src/terminal_args.rs"]
mod terminal_args;

#[test]
fn launch_scans_and_parser_agree_on_value_flags() {
    let lua = Lua::new();
    let wrapper = lua.create_table().unwrap();
    for &flag in terminal_args::VALUE_FLAGS {
        wrapper.set(flag, true).unwrap();
        let args = [flag, "--help", "--frontend", "tui"].map(String::from);
        assert!(terminal_args::wants_terminal(&args), "{flag}");
    }
    lua.globals().set("wrapper", wrapper).unwrap();
    lua.globals()
        .set("root", repo_root().display().to_string())
        .unwrap();
    lua.load(
        r#"
        local launch = dofile(root .. "/examples/nefor-agent/runtime/launch-arguments.lua")
        for flag in pairs(wrapper) do
          assert(launch.value_flags[flag], flag)
          assert(not launch.wants_help({ flag, "--help" }), flag)
        end
        for flag in pairs(launch.value_flags) do assert(wrapper[flag], flag) end
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn example_startup_parser_and_mode_application() {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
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

    lua.globals()
        .set("root", root.display().to_string())
        .unwrap();
    run_lua_test(&lua, &root.join("tests/lua/nefor-agent/startup_test.lua"));
    run_lua_test(
        &lua,
        &root.join("tests/lua/nefor-agent/startup_readiness_test.lua"),
    );

    // The example cannot require a library the shared tree does not ship.
    assert!(
        !root.join("lua/libs/state-tracking").exists(),
        "personal state-tracking library must not ship in the shared Lua tree"
    );
}

async fn run_example(fixture: &str, args: &[&str]) -> std::process::Output {
    use std::{process::Stdio, time::Duration};

    let root = repo_root();
    let scratch = tempfile::tempdir().expect("startup scratch");
    let example = scratch.path().join("example");
    assert!(std::process::Command::new("/bin/cp")
        .arg("-R")
        .arg(root.join("examples/nefor-agent"))
        .arg(&example)
        .status()
        .unwrap()
        .success());
    example_wrapper::install(&example);
    let local_options = match fixture {
        "prepare" | "bad-config" => Some("error('fixture: malformed config', 0)"),
        "unknown-provider" => {
            Some("return { extra_providers = {{name='witness', kind='fixture-unknown'}} }")
        }
        _ => None,
    };
    let local_path = example.join("config/local.lua");
    // Unlink the copied entry itself, even if it is a dangling symlink.
    match std::fs::remove_file(&local_path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("remove copied local preferences: {err}"),
    }
    if let Some(options) = local_options {
        std::fs::write(local_path, options).unwrap();
    }
    if fixture == "shared-model-default" {
        std::fs::write(example.join("config/defaults.lua"),
            "return { provider='mock-plugin', model='fixture-stock-model', reasoning_effort='xhigh', provider_models={}, usage_ids={} }").unwrap();
    }
    let data = scratch.path().join("data");
    std::fs::create_dir_all(data.join("sessions")).expect("session fixture directory");
    let target = scratch.path().join("fixture-target");
    std::fs::create_dir_all(target.join("bin")).expect("classifier layout");
    std::fs::create_dir_all(target.join("debug")).expect("plugin layout");
    for plugin in [
        "tool-gate",
        "mock-plugin",
        "git-worktree",
        "basic-tools",
        "mag-plugin",
        "nefor-tui",
        "openai-provider",
        "chatgpt-provider",
    ] {
        // Under the executor, peers registered during boot start before the
        // session opens, so they must be the real binaries.
        let built =
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor")).with_file_name(plugin);
        std::os::unix::fs::symlink(built, target.join("debug").join(plugin))
            .expect("link built plugin");
    }
    let mut command = tokio::process::Command::new(
        std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor")).with_file_name("nefor"),
    );
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env_clear()
        .current_dir(scratch.path())
        .env("HOME", scratch.path())
        .env("NEFOR_TEST_MAG_DIR", mag_checkout::root())
        .env("NEFOR_DEV_DIR", &root)
        .env("PATH", std::env::var_os("PATH").expect("Git on PATH"))
        .env("CARGO_TARGET_DIR", &target)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("NEFOR_STARTUP_FIXTURE", fixture)
        .env("NEFOR_STARTUP_EXAMPLE", &example)
        .env(
            "NEFOR_TEST_EXAMPLE_FIXTURE",
            root.join("engine/tests/example_startup/fixture.lua"),
        )
        .arg("--config")
        .arg(root.join("engine/tests/example_startup"))
        .arg("--data-dir")
        .arg(data)
        .arg("run")
        .args(args);
    tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .expect("startup should terminate promptly")
        .expect("run nefor")
}

#[tokio::test]
async fn invalid_startup_arguments_keep_stderr_and_usage_status() {
    for (arg, message) in [
        ("--mode", "--mode requires one of: safe, auto, yolo\n"),
        ("--wat", "unknown startup arg: --wat\n"),
    ] {
        let terminal = run_example("usage", &[arg]).await;
        assert_eq!(terminal.status.code(), Some(2), "{terminal:?}");
        assert!(terminal.stdout.is_empty(), "{terminal:?}");
        assert!(
            String::from_utf8_lossy(&terminal.stderr).contains(message),
            "{terminal:?}"
        );

        let output = run_example("usage", &["--frontend", "cli", arg]).await;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).expect("UTF-8 diagnostic");
        let location = stderr
            .strip_prefix("nefor: ")
            .and_then(|s| s.strip_suffix(message))
            .and_then(|s| s.strip_suffix(": "))
            .unwrap_or_else(|| panic!("unexpected diagnostic: {stderr:?}"));
        let (source, line) = location.rsplit_once(':').expect("Lua source and line");
        assert!(source.ends_with("lua/libs/startup/init.lua"), "{source}");
        assert!(line.parse::<usize>().is_ok_and(|n| n > 0), "{line}");
    }
}

#[tokio::test]
async fn example_reports_mag_and_git_worktree_capability_losses() {
    let output = run_example(
        "capability-loss",
        &["--frontend", "cli", "--prompt", "fixture prompt"],
    )
    .await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"fixture: both capability losses reported\n");
}

#[tokio::test]
async fn prepare_packages_exits_without_loading_local_config_or_composing_actors() {
    let output = run_example("prepare", &["--prepare-packages"]).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[tokio::test]
async fn engine_selects_model_from_authored_shared_defaults() {
    let output = run_example(
        "shared-model-default",
        &["--frontend", "cli", "--prompt", "fixture prompt"],
    )
    .await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"fixture: engine selected authored stock model\n"
    );
}

#[tokio::test]
async fn example_openai_providers_share_one_encoded_retry_policy() {
    let output = run_example(
        "provider-retry",
        &["--frontend", "cli", "--prompt", "fixture prompt"],
    )
    .await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.stdout,
        b"fixture: provider commands share one retry policy\n"
    );
}

#[tokio::test]
async fn bad_config_prevents_composition() {
    let cli = ["--frontend", "cli", "--prompt", "fixture prompt"];
    for args in [&[][..], &cli[..]] {
        let output = run_example("bad-config", args).await;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("fixture: malformed config"),
            "{output:?}"
        );
    }
}

#[tokio::test]
async fn unknown_provider_is_an_init_failure_not_a_usage_error() {
    let cli = ["--frontend", "cli", "--prompt", "fixture prompt"];
    for args in [&[][..], &cli[..]] {
        let output = run_example("unknown-provider", args).await;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("examples/nefor-agent/init.lua: unknown provider kind: fixture-unknown"),
            "{output:?}"
        );
    }
}

#[tokio::test]
async fn clean_mag_exit_without_transport_failure_settles_outstanding_request() {
    let output = run_example(
        "mag-clean-exit",
        &["--frontend", "cli", "--prompt", "fixture prompt"],
    )
    .await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"fixture: clean MAG exit settled\n");
}

#[tokio::test]
async fn missing_cli_resume_preserves_acquisition_error_without_submit_or_flush() {
    let output = run_example(
        "missing-cli-resume",
        &[
            "--frontend",
            "cli",
            "--resume",
            "missing",
            "--prompt",
            "must not submit",
            "--format",
            "json",
        ],
    )
    .await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let outcome: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("CLI JSON outcome");
    assert_eq!(outcome["status"], "error");
    assert_eq!(outcome["error"]["code"], "session_failure");
    assert_eq!(
        outcome["error"]["message"],
        "session 'missing' does not exist"
    );
    assert!(outcome.get("session_id").is_none());
    assert!(
        stderr.contains("session 'missing' does not exist"),
        "{stderr}"
    );
    assert!(!stderr.contains("No session transcript"), "{stderr}");
    assert!(!stderr.contains("unexpected startup event"), "{stderr}");
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
