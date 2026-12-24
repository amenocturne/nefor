use super::*;
use serde_json::json;

fn unbounded() -> Value {
    json!({ "present": false, "milliseconds": 0 })
}

#[tokio::test]
async fn rejects_empty_argv() {
    assert!(matches!(
        run(&json!({"argv": [], "cwd": "/", "timeout": unbounded()})).await,
        Err(ToolError::BadArgs { .. })
    ));
}

#[tokio::test]
async fn names_a_missing_working_folder_but_not_for_a_missing_program() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    for cwd in [dir.path().join("gone"), file] {
        let args = json!({"argv": ["/bin/sh"], "cwd": cwd, "timeout": unbounded()});
        assert_eq!(
            run(&args).await.unwrap_err().to_string(),
            format!(
                "cannot run `/bin/sh`: there is no folder `{}` to run it in",
                cwd.display()
            )
        );
    }
    let args = json!({"argv": ["/no/program"], "cwd": dir.path(), "timeout": unbounded()});
    assert!(matches!(
        run(&args).await,
        Err(ToolError::ProcessSpawn { .. })
    ));
}

#[tokio::test]
async fn preserves_argument_boundaries_and_nonzero_status() {
    let result = run(&json!({
        "argv": ["/bin/sh", "-c", "printf '%s' \"$1\"; printf err >&2; exit 7", "sh", "a b"],
        "cwd": "/",
        "timeout": unbounded()
    }))
    .await
    .unwrap();
    assert_eq!(result["stdout"], "a b");
    assert_eq!(result["stderr"], "err");
    assert_eq!(result["termination"], json!({ "kind": "code", "code": 7 }));
}

#[cfg(unix)]
#[tokio::test]
async fn reports_signal_termination() {
    let result = run(&json!({
        "argv": ["/bin/sh", "-c", "kill -TERM $$"],
        "cwd": "/",
        "timeout": unbounded()
    }))
    .await
    .unwrap();
    assert_eq!(
        result["termination"],
        json!({ "kind": "signal", "signal": libc::SIGTERM })
    );
}

#[tokio::test]
async fn forwards_stdin() {
    let result = run(&json!({
        "argv": ["cat"], "cwd": "/", "timeout": unbounded(), "stdin": "hello"
    }))
    .await
    .unwrap();
    assert_eq!(result["stdout"], "hello");
}

#[tokio::test]
async fn cancellation_retains_unreaped_leader_while_descendant_holds_pipes() {
    let directory = tempfile::tempdir().unwrap();
    let pid_file = directory.path().join("leader");
    let script = format!(
        "echo $$ > {}; printf started; sleep 30 & exit 0",
        pid_file.display()
    );
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let invocation = tokio::spawn(async move {
        run_cancellable_streaming(
            &json!({ "argv": ["/bin/sh", "-c", script], "cwd": "/", "timeout": unbounded() }),
            Some(cancel_rx),
            None,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            // The shell creates the file before it writes to it.
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if let Ok(pid) = text.trim().parse::<libc::pid_t>() {
                let status = std::process::Command::new("/bin/ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                    .unwrap();
                if status.stdout.trim_ascii_start().starts_with(b"Z") {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !invocation.is_finished(),
        "descendant still holds stdout/stderr"
    );
    cancel_tx.send(()).unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(20), invocation)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(error, ToolError::ProcessCancelled { stdout, stderr }
        if stdout == "started" && stderr.is_empty())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn timeout_includes_descendant_pipes_after_leader_exit() {
    let directory = tempfile::tempdir().unwrap();
    let descendant = directory.path().join("descendant");
    let script = format!(
        "printf started; printf warning >&2; sleep 30 & echo $! > {}; exit 0",
        descendant.display()
    );
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run(&json!({
            "argv": ["/bin/sh", "-c", script], "cwd": "/",
            "timeout": {"present": true, "milliseconds": 1000}
        })),
    )
    .await
    .expect("deadline survives leader exit")
    .unwrap_err();
    assert!(
        matches!(error, ToolError::ProcessTimeout {timeout_ms:1000, stdout, stderr}
        if stdout == "started" && stderr == "warning")
    );
    let pid: i32 = std::fs::read_to_string(descendant)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while unsafe { libc::kill(pid, 0) } != -1 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("descendant does not survive timeout");
}
