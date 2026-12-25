//! Liveness integration test for the mag plugin.
//!
//! Spawns the compiled `mag-plugin` binary over stdio JSON lines, waits for
//! its `{"ready":true}` line, asserts it loaded its kernel (via
//! the `mag.hello` advertisement), and round-trips a `mag.ping`/`mag.pong`.
//! Mirrors the subprocess-driving pattern from
//! `plugins/basic-tools/tests/concurrency.rs`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::time::timeout;

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin"))
}

/// The program with the node declarations of the example.
async fn spawn_mag() -> Child {
    let mut cmd = tokio::process::Command::new(binary_path());
    cmd.arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/nodes/declarations.json"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.spawn().expect("spawn mag-plugin")
}

/// Generous read timeout: a passing run completes in well under a second,
/// but on a heavily loaded machine (parallel workspace builds) the child
/// spawn itself can stall for tens of seconds. The bound only affects how
/// fast a genuine failure is reported.
const READ_TIMEOUT: Duration = Duration::from_secs(120);

async fn read_outgoing<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    expecting: &str,
) -> Map<String, Value> {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("mag stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => serde_json::from_str(line.trim_end()).expect("parse output line"),
        Ok(Err(e)) => panic!("read mag stdout while expecting {expecting}: {e}"),
        Err(_) => panic!("timed out waiting for mag output while expecting {expecting}"),
    }
}

async fn send_event(stdin: &mut ChildStdin, body: Map<String, Value>) {
    let mut line = serde_json::json!({"from": "engine", "body": body}).to_string();
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.flush().await.expect("flush line");
}

/// MAG's first line is `{"ready":true}`; nothing is sent back.
async fn expect_ready<R: AsyncBufReadExt + Unpin>(reader: &mut R) {
    assert_eq!(
        Value::Object(read_outgoing(reader, "ready").await),
        serde_json::json!({"ready": true}),
        "first line must be ready"
    );
}

fn event_kind(out: &Map<String, Value>) -> Option<&str> {
    out.get("kind").and_then(Value::as_str)
}

#[tokio::test]
async fn reports_ready_loads_kernel_and_answers_ping() {
    let mut child = spawn_mag().await;
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    // Drain the plugin's stderr so its tracing output surfaces in the
    // test log on failure (and its pipe can never fill up).
    let stderr = child.stderr.take().expect("stderr");
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("[mag stderr] {line}");
        }
    });

    // 1. Ready: the plugin's first line is `{"ready":true}`.
    expect_ready(&mut reader).await;

    // 2. Kernel loaded: the next event is `mag.hello`, which names it.
    let hello = read_outgoing(&mut reader, "mag.hello").await;
    assert_eq!(event_kind(&hello), Some("mag.hello"));
    assert_eq!(
        hello.get("kernel").and_then(Value::as_str),
        Some("mag-kernel"),
        "hello must name the kernel"
    );

    // 3. Liveness: ping -> pong echoing the id.
    let mut ping = Map::new();
    ping.insert("kind".into(), Value::String("mag.ping".into()));
    ping.insert("id".into(), Value::String("ping-1".into()));
    send_event(&mut stdin, ping).await;

    let pong = loop {
        let out = read_outgoing(&mut reader, "mag.pong").await;
        if event_kind(&out) == Some("mag.pong") {
            break out;
        }
    };
    assert_eq!(
        pong.get("in_reply_to").and_then(Value::as_str),
        Some("ping-1"),
        "pong must echo the ping id"
    );

    drop(stdin);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
}
