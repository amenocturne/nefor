#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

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

const FORKING_GIT: &str = r#"#!/bin/sh
f() { i=0; while [ $i -lt 100 ]; do sleep 30 & i=$((i+1)); done; wait; }
f & f & f &
echo $$ > "$MARKERS/grandchild"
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
    quit_while_git_runs(FAKE_GIT).await;
}

// Several runs, because each one kills the group at an arbitrary point of its
// members' forks. A child that escapes holds Git's output pipes.
#[tokio::test]
async fn eof_kills_children_a_git_job_is_forking() {
    for _ in 0..5 {
        let group = quit_while_git_runs(FORKING_GIT).await;
        // Killed children stay zombies until init reaps them.
        timeout(Duration::from_secs(5), async {
            // SAFETY: signal 0 only checks that the group exists.
            while unsafe { libc::killpg(group, 0) } == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a child escaped the kill");
    }
}

async fn quit_while_git_runs(script: &str) -> i32 {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let markers = temp.path().join("markers");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&markers).unwrap();
    let git = bin.join("git");
    std::fs::write(&git, script).unwrap();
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
    let ready = stdout.next_line().await.unwrap().unwrap();
    assert_eq!(ready, r#"{"ready":true}"#);
    let request = json!({
        "id": "blocked", "operation": "git_worktree_root",
        "args": {"directory": temp.path()},
    });
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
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
    git
}
