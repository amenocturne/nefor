//! The built plugin, spoken to as its owner does: one JSON object per line.

use serde_json::{json, Value};
use std::{
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

pub(crate) struct Plugin {
    process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

/// What a command printed while it ran.
#[derive(Default)]
pub(crate) struct Live {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) lines: u128,
}

impl Plugin {
    pub(crate) async fn start() -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_basic-tools"))
            .args(["--read-file-max-bytes", "4096"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap()).lines();
        let mut plugin = Self {
            process,
            input,
            output,
        };
        assert_eq!(plugin.next().await, json!({ "ready": true }));
        plugin
    }

    pub(crate) async fn send(&mut self, request: Value) {
        let line = format!("{request}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
    }

    pub(crate) async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(60), self.output.next_line());
        let line = line.await.expect("the plugin wrote nothing");
        serde_json::from_str(&line.unwrap().expect("the plugin exited")).unwrap()
    }

    /// Closes its input, as an owner that quits does.
    pub(crate) async fn finish(self) -> ExitStatus {
        let Self {
            mut process,
            input,
            output: _output,
        } = self;
        drop(input);
        process.wait().await.unwrap()
    }

    /// Everything streamed until the next result, whichever call it is from.
    pub(crate) async fn streams_and_result(&mut self) -> (Live, Value) {
        let mut live = Live::default();
        loop {
            let line = self.next().await;
            let text = match line["stream"].as_str() {
                Some("stdout") => &mut live.stdout,
                Some(_) => &mut live.stderr,
                None => return (live, line),
            };
            text.push_str(line["text"].as_str().unwrap());
            live.lines += 1;
        }
    }
}

pub(crate) fn shell(id: &str, script: &str) -> Value {
    json!({"id": id, "operation": "shell.script", "args": {
        "script": script, "cwd": "/", "timeout": {"present": false, "milliseconds": 0}}})
}
