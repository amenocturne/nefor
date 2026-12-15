use std::process::Stdio;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[tokio::test]
async fn answers_each_request_with_one_line_carrying_its_id() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_git-worktree"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(
        stdout.next_line().await.unwrap().unwrap(),
        r#"{"ready":true}"#
    );
    let requests = [
        "not json",
        r#"{"id":"relative","operation":"git_worktree_root","args":{"directory":"relative"}}"#,
        r#"{"id":"unknown","operation":"remove"}"#,
    ];
    for line in requests {
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    drop(stdin);
    let mut results = Vec::new();
    while let Some(line) = stdout.next_line().await.unwrap() {
        results.push(serde_json::from_str::<Value>(&line).unwrap());
    }
    results.sort_by_key(|result| result["id"].to_string());
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["id"], "relative");
    assert_eq!(results[0]["output"]["error"]["kind"], json!("invalid-path"));
    assert_eq!(results[1]["id"], "unknown");
    assert_eq!(results[1]["output"]["error"]["kind"], json!("invalid-args"));
    assert!(child.wait().await.unwrap().success());
}
