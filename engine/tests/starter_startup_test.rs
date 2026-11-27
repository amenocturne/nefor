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

async fn run_starter(fixture: &str, args: &[&str]) -> std::process::Output {
    use std::{process::Stdio, time::Duration};

    let root = repo_root();
    let scratch = tempfile::tempdir().expect("startup scratch");
    let target = scratch.path().join("fixture-target");
    std::fs::create_dir_all(target.join("bin")).expect("classifier layout");
    std::fs::create_dir_all(target.join("debug")).expect("plugin layout");
    for plugin in [
        "tool-gate",
        "git-worktree",
        "basic-tools",
        "mag-plugin",
        "nefor-tui",
    ] {
        std::fs::write(target.join("debug").join(plugin), "").expect("placeholder plugin");
    }
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_nefor"));
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env_clear()
        .current_dir(scratch.path())
        .env("HOME", scratch.path())
        .env("NEFOR_DEV_DIR", &root)
        .env("PATH", std::env::var_os("PATH").expect("Git on PATH"))
        .env("CARGO_TARGET_DIR", &target)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_COUNT", "1")
        .env(
            "GIT_CONFIG_KEY_0",
            format!("url.{}.insteadOf", root.display()),
        )
        .env(
            "GIT_CONFIG_VALUE_0",
            "https://github.com/amenocturne/nefor.git",
        )
        .env("NEFOR_STARTUP_FIXTURE", fixture)
        .arg("--config")
        .arg(root.join("engine/tests/starter_startup"))
        .arg("--data-dir")
        .arg(scratch.path().join("data"))
        .arg("run")
        .args(args);
    tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .expect("startup should terminate promptly")
        .expect("run nefor")
}

#[tokio::test]
async fn invalid_startup_arguments_keep_stderr_and_usage_status() {
    for (args, message) in [
        (["--mode"], "--mode requires one of: safe, auto, yolo\n"),
        (["--wat"], "unknown startup arg: --wat\n"),
    ] {
        let output = run_starter("usage", &args).await;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).expect("UTF-8 diagnostic");
        let (_, diagnostic) = stderr
            .split_once('\n')
            .expect("clone progress and diagnostic");
        assert!(stderr.starts_with("Installing package loader at "));
        let location = diagnostic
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
async fn starter_reports_git_worktree_and_lead_workflow_capability_loss() {
    let output = run_starter("capability-loss", &[]).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"fixture: both capability losses reported\n");
}

#[tokio::test]
async fn prepare_packages_exits_without_loading_local_config_or_composing_actors() {
    let output = run_starter("prepare", &["--prepare-packages"]).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("Installing package loader at "));
}

#[tokio::test]
async fn bad_config_prevents_composition() {
    let output = run_starter("bad-config", &[]).await;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("fixture: malformed config"),
        "{output:?}"
    );
}

#[tokio::test]
async fn unknown_provider_is_an_init_failure_not_a_usage_error() {
    let output = run_starter("unknown-provider", &[]).await;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("examples/nefor-agent/init.lua: unknown provider kind: fixture-unknown"),
        "{output:?}"
    );
}
