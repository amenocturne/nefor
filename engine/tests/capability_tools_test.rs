//! Process-level action broker lifecycle tests and ordered file-approval oracle tests.

use std::path::PathBuf;

#[path = "support/nefor_process.rs"]
mod nefor_process;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[tokio::test]
async fn actions_follow_real_broker_replay_and_backend_lifecycle() {
    use serde_json::{json, Value};
    use std::{fs, process::Stdio, time::Duration};

    let root = repo_root();
    let scratch_root = root.join("tmp");
    fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let data = scratch.path().join("data");
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/tool/action_broker_fixture.lua"),
    )
    .unwrap();
    let record = |payload: String| {
        json!({"ts": "2026-01-01T00:00:00.000Z", "origin": "step", "payload": payload}).to_string()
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
    let output = nefor_process::output_within(
        Duration::from_secs(8),
        tokio::process::Command::new(
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("nefor"),
        )
        .stdin(Stdio::null())
        .env_clear()
        .env("HOME", scratch.path())
        .env("FIXTURE_ROOT", &root)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(scratch.path())
        .arg("--config")
        .arg(scratch.path())
        .arg("--data-dir")
        .arg(&data),
    )
    .await
    .expect("action broker fixture timed out");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("action broker fixture complete"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frames: Vec<Value> = fs::read_to_string(data.join("native.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    for (frame, name) in frames.iter().zip(["live-direct", "live-routed"]) {
        assert_eq!(frame["operation"], "read_file");
        assert_eq!(frame["args"]["path"], name);
    }
}

#[path = "file_approval_order/oracle.rs"]
mod file_approval_order;
