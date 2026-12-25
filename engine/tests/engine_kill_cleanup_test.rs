//! Killing the engine closes every pipe it holds. Each direct child sees EOF
//! and cleans up its own children.
//!
//! From the other side, the engine lives as long as its initial command: when
//! the executor dies without sending Exit, the engine exits with its status.

use std::{
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Command, Stdio},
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
assert(nefor.engine.exec { "/bin/sh", "-c", [[echo $PPID > "$1/executor.tmp" && mv "$1/executor.tmp" "$1/executor"]], "pid", root })
assert(nefor.spawn { command = { "/bin/sh", "-c", [[
  sleep 300 & echo $! > "$1/grandchild.tmp" && mv "$1/grandchild.tmp" "$1/grandchild"
  echo $$ > "$1/job.tmp" && mv "$1/job.tmp" "$1/job"
  child=$!
  cat >/dev/null
  kill "$child"
  wait
]], "job", root } })
-- A plugin the engine runs, which ends at EOF on its stdin.
assert(nefor.spawn { command = { "/bin/sh", "-c",
  [[echo $$ > "$1/peer.tmp" && mv "$1/peer.tmp" "$1/peer"; exec cat >/dev/null]], "peer", root } })
"#,
    )
    .unwrap();
    let mut child = engine_with_executor(&root);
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
        .arg(root)
        .arg(root)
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
assert(nefor.spawn { command = { "/bin/sh", "-c",
  [[echo $$ > "$1/peer.tmp" && mv "$1/peer.tmp" "$1/peer"; exec cat >/dev/null]], "peer", root } })
-- Die once the peer runs, without nefor.engine.exit: no Exit can follow.
nefor.engine.exec { "/bin/sh", "-c", [[
  for _ in $(seq 3000); do [ -e "$1/peer" ] && break; sleep 0.01; done
  kill -9 "$PPID"
]], "die", root }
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

#[test]
fn an_executor_whose_lua_is_stuck_in_a_call_still_ends_with_the_engine() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("init.lua"),
        r#"
local root = nefor.runtime.argv[1]
nefor.engine.exec { "/bin/sh", "-c", [[
  echo $$ > "$1/stuck.tmp" && mv "$1/stuck.tmp" "$1/stuck"
  echo $PPID > "$1/executor.tmp" && mv "$1/executor.tmp" "$1/executor"
  exec sleep 300]], "stuck", root }
"#,
    )
    .unwrap();
    let mut child = engine_with_executor(&root);
    wait_for("Lua to be stuck", || root.join("executor").exists());
    child.kill().unwrap();
    child.wait().unwrap();
    let executor = pid(&root, "executor");
    wait_for("the executor to end", || !alive(executor));
    // SAFETY: kill takes no pointers. Nobody else ends this one.
    unsafe { libc::kill(pid(&root, "stuck"), libc::SIGKILL) };
}

#[test]
fn a_config_with_a_mistake_is_run_once_and_ends_the_engine_with_status_two() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("init.lua"),
        r#"
local starts <close> = assert(io.open(nefor.runtime.argv[1] .. "/starts", "a"))
starts:write("start")
error("a mistake")
"#,
    )
    .unwrap();
    let status = engine_with_executor(&root).wait().unwrap();
    assert_eq!(status.code(), Some(2), "{status}");
    let starts = std::fs::read_to_string(root.join("starts")).unwrap();
    assert_eq!(starts, "start");
}

// A plugin that fails must exit, or whoever waits for its answer waits forever.
// With nobody reading its output it can't write its first line, and its report
// of that panics.
#[test]
fn plugins_exit_when_their_output_is_gone_though_stdin_stays_open() {
    let temp = tempfile::tempdir().unwrap();
    let retry = r#"{"max_attempts":1,"max_rounds":1,"backoff_multiplier":2,"initial_delay_ms":1,"max_delay_ms":1,"round_cooldown_ms":1,"jitter_bps":0,"connect_timeout_ms":1000,"response_headers_timeout_ms":1000,"short_request_timeout_ms":1000}"#;
    let url = "http://127.0.0.1:1";
    let limits = [
        "--read-file-max-bytes=1024",
        "--edit-file-max-bytes=1024",
        "--image-file-max-bytes=1024",
        "--sent-image-max-bytes=1024",
        "--command-output-max-bytes=1024",
    ];
    let plugins: [(&str, &[&str]); 5] = [
        ("basic-tools", &limits),
        ("chatgpt-provider", &["--base-url", url]),
        ("mag-plugin", &[]),
        (
            "openai-provider",
            &["--name", "p", "--base-url", url, "--retry-policy", retry],
        ),
        ("tool-gate", &[]),
    ];
    let start = |(name, args): (&str, &[&str]), stdin: Stdio, output: [Stdio; 2]| {
        let [stdout, stderr] = output;
        Command::new(Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name(name))
            .args(args)
            .env("HOME", temp.path())
            .env("NEFOR_DATA_DIR", temp.path())
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap_or_else(|error| panic!("start {name}: {error}"))
    };
    // macOS checks a new executable on its first start, for seconds on a busy
    // machine. Take that out of the wait below.
    for plugin in plugins {
        let output = [Stdio::null(), Stdio::null()];
        start(plugin, Stdio::null(), output).wait().unwrap();
    }
    let mut running = plugins.map(|plugin| {
        // Shut down, not only closed: a process another test starts right now
        // can inherit a copy of the reader.
        let (reader, writer) = UnixStream::pair().unwrap();
        reader.shutdown(Shutdown::Both).unwrap();
        let writer = OwnedFd::from(writer);
        let output = [writer.try_clone().unwrap().into(), writer.into()];
        (plugin.0, start(plugin, Stdio::piped(), output))
    });
    let deadline = Instant::now() + LIMIT;
    let mut stuck = Vec::new();
    for (name, child) in &mut running {
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                stuck.push(*name);
                child.kill().unwrap();
                child.wait().unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(stuck.is_empty(), "still running: {stuck:?}");
}
