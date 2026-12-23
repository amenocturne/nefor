//! Contracts for the shared startup parser and the readiness library.

use std::path::PathBuf;

use mlua::Lua;

#[path = "support/example_wrapper.rs"]
mod example_wrapper;
#[path = "support/nefor_process.rs"]
mod nefor_process;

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

/// A Lua state with the shared libraries, and the repository's root as `root`.
fn lua_with_libraries() -> Lua {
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
    lua
}

#[test]
fn a_wrong_setting_stops_the_example_and_is_named() {
    run_lua_test(
        &lua_with_libraries(),
        &repo_root().join("tests/lua/nefor-agent/settings_test.lua"),
    );
}

#[test]
fn example_startup_parser_and_mode_application() {
    let lua = lua_with_libraries();
    let root = repo_root();
    run_lua_test(&lua, &root.join("tests/lua/nefor-agent/startup_test.lua"));
    run_lua_test(
        &lua,
        &root.join("tests/lua/nefor-agent/startup_readiness_test.lua"),
    );
    run_lua_test(
        &lua,
        &root.join("tests/lua/nefor-agent/process_loss_test.lua"),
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
        let settings = example.join("config/settings.lua");
        let source = std::fs::read_to_string(&settings).unwrap();
        let edited = source.replacen("\"mock-model\"", "\"fixture-stock-model\"", 1);
        assert_ne!(edited, source);
        std::fs::write(&settings, edited).unwrap();
    }
    let data = scratch.path().join("data");
    std::fs::create_dir_all(data.join("sessions")).expect("session fixture directory");
    if fixture == "own-sessions-root" {
        let own = scratch.path().join("own-sessions");
        std::fs::create_dir(&own).unwrap();
        for (folder, id) in [(&own, "mine"), (&data.join("sessions"), "elsewhere")] {
            std::fs::write(
                folder.join(format!("{id}.jsonl")),
                format!(
                    "{}\n{}\n",
                    serde_json::json!({"started_at": "2026-07-10T12:30:00Z"}),
                    serde_json::json!({"payload": serde_json::json!({
                        "body": {"kind": "chat.input.submit", "text": id}
                    }).to_string()})
                ),
            )
            .unwrap();
        }
        // The edit a person makes to keep sessions in a folder of their own.
        let settings = example.join("config/settings.lua");
        let source = std::fs::read_to_string(&settings).unwrap();
        let chosen = source
            .lines()
            .find(|line| line.starts_with("  sessions_folder ="))
            .expect("the example chooses its sessions folder");
        let edited = format!("  sessions_folder = {:?},", own.display().to_string());
        std::fs::write(&settings, source.replacen(chosen, &edited, 1)).unwrap();
    }
    let target = scratch.path().join("fixture-target");
    std::fs::create_dir_all(target.join("bin")).expect("classifier layout");
    std::fs::create_dir_all(target.join("debug")).expect("plugin layout");
    for plugin in [
        "tool-gate",
        "mock-plugin",
        "git-worktree",
        "basic-tools",
        "mag-plugin",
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
    let executor = std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor"));
    let config = root.join("engine/tests/example_startup");
    // These probes stop before installing actors, so there is no frontend
    // to connect or session to flush. Never start the live provider commands.
    let mut command = if matches!(
        fixture,
        "shared-model-default" | "provider-retry" | "own-sessions-root"
    ) {
        let mut engine = tokio::process::Command::new(executor.with_file_name("nefor-engine"));
        engine
            .arg(executor)
            .arg("--private-executor-child-v1")
            .arg(&config)
            .arg(&data)
            .arg("--");
        if args.is_empty() {
            engine.args(["--exec", "--mode", "auto"]);
        } else {
            engine.args(args);
        }
        engine
    } else {
        let mut wrapper = tokio::process::Command::new(executor.with_file_name("nefor"));
        wrapper
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(&data)
            .args(args);
        wrapper
    };
    command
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
        .env("NEFOR_CONFIG_DIR", &config)
        .env("NEFOR_DATA_DIR", &data);
    // Exec reads controls only once ready. Queue stop so session-open probes
    // finish through the real shutdown and flush handshake without a turn.
    if matches!(fixture, "capability-loss" | "mag-clean-exit") {
        let controls = scratch.path().join("controls");
        std::fs::write(&controls, "{\"type\":\"stop\"}\n").unwrap();
        command.stdin(std::fs::File::open(controls).unwrap());
    }
    nefor_process::output_within(Duration::from_secs(10), &mut command)
        .await
        .expect("startup should terminate promptly")
}

#[tokio::test]
async fn invalid_startup_arguments_keep_stderr_and_usage_status() {
    for flag in ["--permission-mode", "--wat", "--frontend", "--yolo"] {
        for args in [vec![flag], vec!["exec", flag]] {
            let output = run_example("usage", &args).await;
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty());
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            assert!(
                diagnostic.contains(flag)
                    && if flag == "--permission-mode" {
                        diagnostic.contains("a value is required")
                            && diagnostic.contains("possible values: safe, auto, yolo")
                            && diagnostic.contains("--help")
                    } else {
                        diagnostic.contains("unexpected argument") && diagnostic.contains("Usage:")
                    },
                "{diagnostic}"
            );
        }
    }
}

#[tokio::test]
async fn example_reports_mag_and_git_worktree_capability_losses() {
    let output = run_example("capability-loss", &["exec"]).await;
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
    let output = run_example("shared-model-default", &[]).await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"fixture: engine selected authored stock model\n"
    );
}

#[tokio::test]
async fn example_openai_providers_share_one_encoded_retry_policy() {
    let output = run_example("provider-retry", &[]).await;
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
async fn saved_sessions_are_found_in_the_folder_the_config_chose() {
    for (selector, found) in [
        ("--last", "resumes mine"),
        ("--picker", "startup picker lists mine"),
    ] {
        let args = ["--channel", "/unused", selector, "--mode", "safe"];
        let output = run_example("own-sessions-root", &args).await;
        assert!(output.status.success(), "{selector}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("fixture: {found}; /resume lists mine\n"),
            "{selector}"
        );
    }
}

#[tokio::test]
async fn bad_config_prevents_composition() {
    let cli = ["exec", "--one-shot", "fixture prompt"];
    for args in [&[][..], &cli[..]] {
        let output = run_example("bad-config", args).await;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("invalid_local_config:")
                && String::from_utf8_lossy(&output.stderr).contains("fixture: malformed config"),
            "{output:?}"
        );
    }
}

#[tokio::test]
async fn unknown_provider_stops_startup_with_exit_2() {
    let cli = ["exec", "--one-shot", "fixture prompt"];
    for args in [&[][..], &cli[..]] {
        let output = run_example("unknown-provider", args).await;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("invalid_setting: config/local.lua: `extra_providers`: \"witness\" has the kind \"fixture-unknown\""),
            "{output:?}"
        );
    }
}

#[tokio::test]
async fn clean_mag_exit_without_transport_failure_settles_outstanding_request() {
    let output = run_example("mag-clean-exit", &["exec"]).await;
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
            "exec",
            "--one-shot",
            "--json",
            "resume",
            "missing",
            "must not submit",
        ],
    )
    .await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    // No session became active: the stream cannot report a turn outcome.
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let frame: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(frame.get("session_id").is_none(), "{frame}");
        assert!(
            !matches!(
                frame["type"].as_str(),
                Some("ready" | "turn_finished" | "flushed")
            ),
            "{frame}"
        );
    }
    let failure: serde_json::Value = serde_json::from_str(
        stderr
            .lines()
            .find_map(|line| line.strip_prefix("fixture rejection: "))
            .expect("session acquisition failure"),
    )
    .unwrap();
    assert_eq!(failure["from"], "sessions");
    let body = &failure["body"];
    assert_eq!(body["kind"], "sessions.transition_failed");
    assert_eq!(body["operation"], "resume");
    assert_eq!(body["session_id"], "missing");
    assert_eq!(body["message"], "session 'missing' does not exist");
    assert!(
        stderr.contains("nefor: session 'missing' does not exist"),
        "{stderr}"
    );
    assert!(!stderr.contains("No session transcript"), "{stderr}");
    assert!(!stderr.contains("unexpected startup event"), "{stderr}");
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
