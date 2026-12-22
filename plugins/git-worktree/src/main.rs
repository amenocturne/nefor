#![deny(unsafe_code)]

use clap::Parser;
use git_worktree_plugin::{
    CreateSpec, OpenSpec, RootSpec, WorktreeError, CREATE_CAPABILITY, OPEN_CAPABILITY,
    ROOT_CAPABILITY,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinSet};

/// Create, open and locate Git worktrees. Reads one JSON request per line on
/// stdin and writes one JSON result per line on stdout; see the README.
#[derive(Debug, Parser)]
#[command(name = "git-worktree", version, about)]
struct Args {}

#[derive(Deserialize)]
struct Request {
    id: String,
    operation: String,
    #[serde(default = "empty_args")]
    args: Value,
}

fn empty_args() -> Value {
    json!({})
}

#[tokio::main]
async fn main() {
    Args::parse();
    if let Err(error) = run().await {
        eprintln!("git-worktree: {error}");
        std::process::exit(1);
    }
}

async fn run() -> std::io::Result<()> {
    let mut stdout = tokio::io::stdout();
    write_line(&mut stdout, &json!({ "ready": true })).await?;
    // Its own thread, because the runtime can't end while tokio's stdin read is
    // blocked: a panic in the main task would leave the process running, silent.
    let (tx, mut lines) = mpsc::channel(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            if tx.blocking_send(line).is_err() {
                return;
            }
        }
    });
    let mut tasks = JoinSet::new();
    let result = loop {
        tokio::select! {
            completed = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(error) = write_line(&mut stdout, &finished(completed)).await {
                    break Err(error);
                }
            }
            line = lines.recv() => match line {
                Some(Ok(line)) if line.trim().is_empty() => (),
                Some(Ok(line)) => match serde_json::from_str::<Request>(&line) {
                    Ok(request) => {
                        tasks.spawn_blocking(move || {
                            json!({ "id": request.id, "output": invoke(&request.operation, request.args) })
                        });
                    }
                    Err(error) => eprintln!("git-worktree: ignoring malformed request: {error}"),
                },
                None => break Ok(()),
                Some(Err(error)) => break Err(error),
            }
        }
    };
    // Kill the process groups of running Git commands so their blocking tasks
    // end now, then reap them. Effects already made are not rolled back.
    git_worktree_plugin::quit();
    while let Some(completed) = tasks.join_next().await {
        let line = finished(Some(completed));
        if result.is_ok() {
            write_line(&mut stdout, &line).await?;
        }
    }
    result
}

/// A panicking operation is a bug: let it take the process down rather than
/// answer as if it had finished.
fn finished(completed: Option<Result<Value, JoinError>>) -> Value {
    match completed {
        Some(Ok(line)) => line,
        Some(Err(error)) => std::panic::resume_unwind(error.into_panic()),
        None => unreachable!("polled only while tasks are running"),
    }
}

async fn write_line(stdout: &mut tokio::io::Stdout, value: &Value) -> std::io::Result<()> {
    let mut line = value.to_string();
    line.push('\n');
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await
}

fn invoke(operation: &str, args: Value) -> Value {
    match operation {
        CREATE_CAPABILITY => match serde_json::from_value::<CreateSpec>(args) {
            Ok(spec) => match git_worktree_plugin::create(&spec) {
                Ok(worktree) => success(worktree),
                Err(error) => failure(error),
            },
            Err(error) => invalid_args("create", error),
        },
        OPEN_CAPABILITY => match serde_json::from_value::<OpenSpec>(args) {
            Ok(spec) => match git_worktree_plugin::open(&spec) {
                Ok(worktree) => success(worktree),
                Err(error) => failure(error),
            },
            Err(error) => invalid_args("open", error),
        },
        ROOT_CAPABILITY => match serde_json::from_value::<RootSpec>(args) {
            Ok(spec) => match git_worktree_plugin::root(&spec) {
                Ok(root) => json!({ "ok": true, "root": root }),
                Err(error) => failure(error),
            },
            Err(error) => invalid_args("root", error),
        },
        _ => invalid_args("invoke", format!("unknown operation {operation}")),
    }
}

fn success(worktree: impl Serialize) -> Value {
    json!({ "ok": true, "worktree": worktree })
}

fn failure(error: WorktreeError) -> Value {
    json!({ "ok": false, "error": error })
}

fn invalid_args(operation: &'static str, error: impl std::fmt::Display) -> Value {
    failure(WorktreeError {
        operation,
        kind: "invalid-args",
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_capability_uses_git_worktree_scope() {
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("repo");
        let linked = temp.path().join("linked worktree ");
        std::fs::create_dir(&repository).unwrap();
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
            vec![
                "worktree",
                "add",
                "--detach",
                linked.to_str().unwrap(),
                "HEAD",
            ],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        for worktree in [&repository, &linked] {
            let nested = worktree.join("nested dir");
            std::fs::create_dir(&nested).unwrap();
            assert_eq!(
                invoke(ROOT_CAPABILITY, json!({ "directory": nested })),
                json!({ "ok": true, "root": worktree.canonicalize().unwrap() }),
            );
        }
        let no_root = invoke(ROOT_CAPABILITY, json!({ "directory": temp.path() }));
        assert_eq!(no_root["ok"], false, "{no_root}");
        assert_eq!(no_root["error"]["kind"], "no-worktree");
        assert!(no_root.get("root").is_none());
    }

    #[test]
    fn root_capability_requires_only_an_absolute_directory() {
        let relative = invoke(ROOT_CAPABILITY, json!({ "directory": "relative" }));
        assert_eq!(relative["ok"], false, "{relative}");
        assert_eq!(relative["error"]["kind"], "invalid-path");
        let override_cwd = invoke(ROOT_CAPABILITY, json!({ "directory": "/", "cwd": "/" }));
        assert_eq!(override_cwd["ok"], false, "{override_cwd}");
        assert_eq!(override_cwd["error"]["kind"], "invalid-args");
    }

    #[test]
    fn malformed_create_returns_structured_failure() {
        let output = invoke(CREATE_CAPABILITY, json!({ "repository": "/tmp" }));
        assert_eq!(output.get("ok").and_then(Value::as_bool), Some(false));
        assert_eq!(
            output.pointer("/error/kind").and_then(Value::as_str),
            Some("invalid-args")
        );
    }

    #[test]
    fn unknown_operation_returns_structured_failure() {
        let output = invoke("remove", json!({}));
        assert_eq!(output["ok"], false, "{output}");
        assert_eq!(output["error"]["kind"], "invalid-args");
    }
}
