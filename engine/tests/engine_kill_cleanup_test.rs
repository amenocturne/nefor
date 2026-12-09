#![cfg(unix)]

//! Killing the engine closes every pipe it holds. Each direct child sees EOF
//! and cleans up after itself: the executor kills the process groups of its
//! unreaped jobs, and a plugin that reads its stdin to the end exits.
//!
//! From the other side, the engine lives as long as its initial command: when
//! the executor dies without sending Exit, the engine exits with its status.

use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(5);

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pid(root: &Path, name: &str) -> libc::pid_t {
    std::fs::read_to_string(root.join(name))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn engine_sigkill_makes_children_clean_up_their_own_jobs_on_eof() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("init.lua"),
        r#"
local root = nefor.runtime.argv[1]
function dispatch() end
-- An executor-local job in its own group, with a background grandchild.
nefor.process.spawn { cmd = "/bin/sh", args = { "-c", [[
  sleep 300 & echo $! > "$1/grandchild.tmp" && mv "$1/grandchild.tmp" "$1/grandchild"
  echo $PPID > "$1/executor.tmp" && mv "$1/executor.tmp" "$1/executor"
  echo $$ > "$1/job.tmp" && mv "$1/job.tmp" "$1/job"
  wait
]], "job", root } }
-- A plugin the engine runs, which ends at EOF on its stdin.
nefor.plugins.spawn { name = "peer", command = { "/bin/sh", "-c",
  [[echo $$ > "$1/peer.tmp" && mv "$1/peer.tmp" "$1/peer"; exec cat >/dev/null]], "peer", root } }
"#,
    )
    .unwrap();
    let engine = Path::new(env!("CARGO_BIN_EXE_nefor-engine"))
        .canonicalize()
        .unwrap();
    let mut child = Command::new(&engine)
        .arg(engine.with_file_name("nefor-lua-executor"))
        .arg("--private-executor-child-v1")
        .arg(nefor_launch::version::PRIVATE_REVISION)
        .arg(&engine)
        .arg(&root)
        .arg(&root)
        .arg("--")
        .arg(&root)
        .env("NEFOR_DATA_DIR", &root)
        .env("NEFOR_LOG_STDERR", "1")
        .spawn()
        .expect("run the engine with the executor");
    wait_for("the job and the peer to start", || {
        ["grandchild", "executor", "job", "peer"]
            .iter()
            .all(|name| root.join(name).exists())
    });
    let pids = ["executor", "job", "grandchild", "peer"].map(|name| (name, pid(&root, name)));
    for (name, pid) in pids {
        assert!(alive(pid), "{name} is not running before the kill");
    }

    child.kill().unwrap();
    child.wait().unwrap();

    for (name, pid) in pids {
        wait_for(name, || !alive(pid));
    }
}

fn engine_with_executor(root: &Path) -> std::process::Child {
    let engine = Path::new(env!("CARGO_BIN_EXE_nefor-engine"))
        .canonicalize()
        .unwrap();
    Command::new(&engine)
        .arg(engine.with_file_name("nefor-lua-executor"))
        .arg("--private-executor-child-v1")
        .arg(nefor_launch::version::PRIVATE_REVISION)
        .arg(&engine)
        .arg(root)
        .arg(root)
        .arg("--")
        .arg(root)
        .env("NEFOR_DATA_DIR", root)
        .env("NEFOR_LOG_STDERR", "1")
        .spawn()
        .expect("run the engine with the executor")
}

#[test]
fn engine_exits_with_its_executor_when_the_executor_dies_without_exit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("init.lua"),
        r#"
local root = nefor.runtime.argv[1]
function dispatch() end
nefor.plugins.spawn { name = "peer", command = { "/bin/sh", "-c",
  [[echo $$ > "$1/peer.tmp" && mv "$1/peer.tmp" "$1/peer"; exec cat >/dev/null]], "peer", root } }
-- Die once the peer runs, without nefor.engine.exit: no Exit can follow.
nefor.process.spawn { cmd = "/bin/sh", args = { "-c", [[
  while [ ! -e "$1/peer" ]; do sleep 0.01; done
  kill -9 "$PPID"
]], "die", root } }
"#,
    )
    .unwrap();
    let mut child = engine_with_executor(&root);
    wait_for("the peer to start", || root.join("peer").exists());
    let peer = pid(&root, "peer");
    let mut status = None;
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_for("the engine to exit after its executor", || {
            status = child.try_wait().unwrap();
            status.is_some()
        })
    }));
    if waited.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the engine outlived its executor");
    }
    let status = status.unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGKILL), "{status}");
    wait_for("the peer to see EOF", || !alive(peer));
}
