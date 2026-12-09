#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use nefor_protocol::{Envelope, PluginName, SystemBody, Timestamp};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

const FAKE_GIT: &str = r#"#!/bin/sh
sleep 300 &
echo $! > "$MARKERS/grandchild"
echo $$ > "$MARKERS/git"
wait
"#;

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn pid(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[tokio::test]
async fn eof_kills_a_running_git_job_group_and_exits() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let markers = temp.path().join("markers");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&markers).unwrap();
    let git = bin.join("git");
    std::fs::write(&git, FAKE_GIT).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_git-worktree"))
        .env("PATH", path)
        .env("MARKERS", &markers)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let from = PluginName::new("test-composition").unwrap();
    let ready = stdout.next_line().await.unwrap().unwrap();
    assert!(ready.contains(r#""ready""#), "{ready}");
    let ready_ok = Envelope::system(from.clone(), Timestamp::now(), SystemBody::ReadyOk);
    let invoke = Envelope::event(
        from,
        Timestamp::now(),
        json!({
            "kind": "git-worktree.capability.invoke", "id": "blocked",
            "capability": "git_worktree_root", "args": {"directory": temp.path()},
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    for envelope in [ready_ok, invoke] {
        stdin
            .write_all(format!("{}\n", envelope.to_line()).as_bytes())
            .await
            .unwrap();
    }
    stdin.flush().await.unwrap();

    let (git, grandchild) = timeout(Duration::from_secs(10), async {
        loop {
            if let (Some(git), Some(grandchild)) =
                (pid(&markers.join("git")), pid(&markers.join("grandchild")))
            {
                break (git, grandchild);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake git did not start");

    drop(stdin);
    let status = timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("plugin did not exit after EOF while Git was running")
        .unwrap();
    assert!(status.success(), "{status:?}");
    timeout(Duration::from_secs(5), async {
        while alive(git) || alive(grandchild) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the Git job's process group outlived the plugin");
}
