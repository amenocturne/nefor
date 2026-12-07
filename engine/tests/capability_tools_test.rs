//! Lua tool definitions over the basic-tools and git-worktree capability
//! plugins, and the compositor wrapper that turns those processes into tool
//! sources. Assertions live in `tests/lua/tool/capability_tools_test.lua`.

use std::path::PathBuf;

use mlua::{Function, Lua, Value};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn capability_tools_advertise_validate_and_forward() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("json");
    let log = lua.create_table().expect("log table");
    let no_op: Function = lua
        .create_function(|_, _: mlua::Variadic<Value>| Ok(()))
        .expect("no-op");
    for level in ["info", "warn", "error", "debug"] {
        log.set(level, no_op.clone()).expect("log level");
    }
    nefor.set("log", log).expect("log");
    lua.globals().set("nefor", nefor).expect("nefor");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let gate_lua = root.join("plugins/tool-gate/lua").display().to_string();
    let kernel_lua = root
        .join("plugins/mag/lua/mag-kernel")
        .display()
        .to_string();
    let fixtures = root.join("tests/lua/tool/fixtures").display().to_string();
    lua.load(format!(
        r#"
        package.path = table.concat({{
          "{lua_root}/?.lua", "{lua_root}/?/init.lua",
          "{kernel_lua}/?.lua",
          "{gate_lua}/?.lua", "{gate_lua}/?/init.lua",
          package.path,
        }}, ";")
        TOOL_FIXTURES = "{fixtures}"
        "#
    ))
    .exec()
    .expect("set package.path");

    let path = root.join("tests/lua/tool/capability_tools_test.lua");
    let src =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    if let Err(e) = lua.load(&src).set_name(path.display().to_string()).exec() {
        panic!("capability_tools_test.lua failed:\n{e}");
    }
}

#[tokio::test]
async fn actions_follow_real_broker_replay_and_backend_lifecycle() {
    use serde_json::{json, Value};
    use std::{fs, process::Stdio, time::Duration};

    let root = repo_root();
    let scratch_root = root.join("tmp");
    fs::create_dir_all(&scratch_root).unwrap();
    for scenario in ["goodbye", "exit"] {
        let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
        let data = scratch.path().join("data");
        fs::create_dir_all(data.join("sessions")).unwrap();
        fs::write(
            scratch.path().join("init.lua"),
            include_str!("../../tests/lua/tool/action_broker_fixture.lua"),
        )
        .unwrap();
        let record = |payload: String| {
            json!({"ts": "2026-01-01T00:00:00.000Z", "origin": "step", "payload": payload})
                .to_string()
        };
        let saved = [
            record(
                json!({"type":"event", "from":"fixture", "body":{
                    "kind":"action.request", "executor":"actions", "id":"saved-direct",
                    "operation":"read_file", "args":{"path":"saved-direct"}
                }})
                .to_string(),
            ),
            record(
                json!({"type":"event", "from":"gate", "body":{
                    "kind":"basic-tools.tool.invoke", "id":"saved-routed",
                    "name":"read_file", "args":{"path":"saved-routed"}
                }})
                .to_string(),
            ),
        ];
        let header = json!({"_session": true, "session_id": "saved"}).to_string();
        fs::write(
            data.join("sessions/saved.jsonl"),
            format!("{header}\n{}\n", saved.join("\n")),
        )
        .unwrap();
        let output = tokio::time::timeout(
            Duration::from_secs(8),
            tokio::process::Command::new(
                std::path::Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("nefor"),
            )
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", scratch.path())
            .env("FIXTURE_ROOT", &root)
            .env("FIXTURE_SCENARIO", scenario)
            .env("NEFOR_LOG_STDERR", "1")
            .current_dir(scratch.path())
            .arg("--config")
            .arg(scratch.path())
            .arg("--data-dir")
            .arg(&data)
            .arg("run")
            .output(),
        )
        .await
        .unwrap_or_else(|_| panic!("{scenario}: action broker fixture timed out"))
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("action broker fixture complete"),
            "{scenario}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let frames: Vec<Value> = fs::read_to_string(data.join("native.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 2);
        for (frame, name) in frames.iter().zip(["live-direct", "live-routed"]) {
            assert_eq!(frame["body"]["kind"], "basic-tools.capability.invoke");
            assert_eq!(frame["body"]["args"]["path"], name);
        }
    }
}

#[tokio::test]
async fn actions_detach_work_on_abrupt_requester_exit() {
    use std::{fs, process::Stdio, time::Duration};

    let root = repo_root();
    let scratch_root = root.join("tmp");
    fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/tool/action_requester_loss_fixture.lua"),
    )
    .unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::process::Command::new(
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("nefor"),
        )
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env_clear()
        .env("HOME", scratch.path())
        .env("FIXTURE_ROOT", &root)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(scratch.path())
        .arg("--config")
        .arg(scratch.path())
        .arg("--data-dir")
        .arg(scratch.path().join("data"))
        .arg("run")
        .output(),
    )
    .await
    .expect("action requester loss fixture timed out")
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("action requester loss fixture complete"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[path = "file_approval_order/oracle.rs"]
mod file_approval_order;

#[tokio::test]
async fn actions_keep_private_read_replies_out_of_real_action_log() {
    use serde_json::Value;
    use std::{fs, process::Stdio, time::Duration};

    let root = repo_root();
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::write(
        data.join("sessions/saved.jsonl"),
        "{\"_session\":true,\"session_id\":\"saved\"}\n",
    )
    .unwrap();
    fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/tool/action_private_broker_fixture.lua"),
    )
    .unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::process::Command::new(
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("nefor"),
        )
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env_clear()
        .env("HOME", scratch.path())
        .env("FIXTURE_ROOT", &root)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(scratch.path())
        .arg("--config")
        .arg(scratch.path())
        .arg("--data-dir")
        .arg(&data)
        .arg("run")
        .output(),
    )
    .await
    .expect("private action broker fixture timed out")
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("private action broker fixture complete"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = fs::read_to_string(data.join("sessions/saved.jsonl")).unwrap();
    assert!(!rows.contains("forged-inbound") && !rows.contains("detached-result-absent"));
    let mut markers = 0;
    let mut outputs = Vec::new();
    for row in rows.lines() {
        let row: Value = serde_json::from_str(row).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let envelope: Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        let kind = body["kind"].as_str().unwrap_or_default();
        if kind == "action.result.pending" {
            assert_eq!(body.as_object().unwrap().len(), 2);
            markers += 1;
        }
        if let Some(output) = body["output"].as_str() {
            outputs.push((kind.to_owned(), output.to_owned()));
        }
    }
    assert_eq!(markers, 1);
    assert_eq!(
        outputs,
        [
            ("action.result".into(), "direct-result-plain".into()),
            ("tool.result".into(), "routed-result-private".into())
        ]
    );
    let native = fs::read_to_string(data.join("native.jsonl")).unwrap();
    assert_eq!(native.lines().count(), 3);
}
