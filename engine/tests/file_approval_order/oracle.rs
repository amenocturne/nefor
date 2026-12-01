use std::{fs, path::PathBuf, process::Stdio, time::Duration};

use serde_json::Value;

async fn check(case: &str, dispatches: usize, completes: bool) {
    // Use the identical fixture against a separately built, unmodified revision.
    let root =
        std::env::var_os("NEFOR_APPROVAL_ORACLE_ROOT").map_or_else(super::repo_root, PathBuf::from);
    let bin = std::env::var_os("NEFOR_APPROVAL_ORACLE_BIN").map_or_else(
        || {
            PathBuf::from(env!("CARGO_BIN_EXE_nefor"))
                .parent()
                .unwrap()
                .to_owned()
        },
        PathBuf::from,
    );
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let json = |p: &std::path::Path| serde_json::to_string(p).unwrap();
    let preamble = format!(
        "ROOT={}\nBIN={}\nDIR={}\nCASE={case:?}\n",
        json(&root),
        json(&bin),
        json(dir)
    );
    fs::write(
        dir.join("init.lua"),
        format!("{preamble}{}", include_str!("init.lua")),
    )
    .unwrap();
    fs::write(
        dir.join("provider.lua"),
        format!("{preamble}{}", include_str!("provider.lua")),
    )
    .unwrap();
    fs::write(dir.join("program.mag"), include_str!("program.mag")).unwrap();
    fs::write(dir.join("edited.txt"), "seed").unwrap();
    let stderr = fs::File::create(dir.join("stderr.log")).unwrap();
    let mut engine = tokio::process::Command::new(bin.join("nefor"));
    engine
        .kill_on_drop(true)
        .env_clear()
        .env("HOME", dir)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .arg("--config")
        .arg(dir)
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("run");
    let status = tokio::time::timeout(Duration::from_secs(8), engine.status()).await;
    let trace = fs::read_to_string(dir.join("trace.jsonl")).unwrap_or_default();
    assert!(
        matches!(status, Ok(Ok(s)) if s.success()),
        "{case}: {status:?}\n{trace}\n{}",
        fs::read_to_string(dir.join("stderr.log")).unwrap()
    );
    let events: Vec<Value> = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let rows = |kind: &str| {
        events
            .iter()
            .filter(|row| row["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let popup = rows("chat.tool.permission_request");
    assert_eq!(popup.len(), 1, "{case}: {trace}");
    assert_eq!(
        popup[0]["args"]["path"],
        dir.join("original.txt").to_str().unwrap()
    );
    assert_eq!(rows("mag.run_result").len(), 1, "{case}: {trace}");
    assert_eq!(
        rows("mag.run_result")[0]["status"],
        if completes { "completed" } else { "killed" },
        "{case}: {trace}"
    );
    let model = fs::read_to_string(dir.join("model.jsonl")).unwrap();
    assert_eq!(
        model.lines().count(),
        if completes { 2 } else { 1 },
        "{case}: {model}"
    );
    let settlements = rows("conversation.fact.recorded");
    assert_eq!(settlements.len(), usize::from(completes), "{case}: {trace}");
    if completes {
        assert_eq!(settlements[0]["event"]["kind"], "tool_result_recorded");
        let second = model.lines().nth(1).unwrap();
        assert!(
            second.contains("write-occurrence") && second.contains("edited.txt"),
            "{second}"
        );
    }
    let position = |row: &Value| events.iter().position(|event| event == row).unwrap();
    let source = rows("basic-tools.tool.invoke");
    let native = rows("capability.result");
    let actions = rows("action.request");
    let edited = fs::read_to_string(dir.join("edited.txt")).unwrap();
    assert_eq!(
        (source.len(), actions.len(), native.len(), edited.as_str()),
        (
            dispatches,
            dispatches,
            dispatches,
            if dispatches == 1 {
                "seed+edited"
            } else {
                "seed"
            }
        ),
        "{case}: {trace}"
    );
    assert!(
        !dir.join("original.txt").exists(),
        "{case}: original args ran"
    );
    if let Some(call) = source.first() {
        assert_eq!(
            call["args"]["path"],
            dir.join("edited.txt").to_str().unwrap()
        );
        assert_eq!(call["args"]["new_string"], "seed+edited");
    }
    let outer: Vec<_> = rows("tool.result")
        .into_iter()
        .filter(|row| row["id"] == popup[0]["id"])
        .collect();
    assert_eq!(outer.len(), 1, "{case}: {trace}");
    if completes {
        assert!(outer[0]["error"].is_null(), "{case}: {trace}");
    } else {
        assert_eq!(
            outer[0]["error"], "tool invocation canceled",
            "{case}: {trace}"
        );
        let cancel = rows("tool-gate.tool.cancel");
        let allow = rows("tool.permission_response");
        assert_eq!(cancel.len(), 1, "{case}: {trace}");
        assert_eq!(cancel[0]["id"], popup[0]["id"]);
        assert_eq!(
            allow.len(),
            if case == "cancel-first" { 1 } else { 2 },
            "{case}: {trace}"
        );
        for response in &allow {
            assert_eq!(response["id"], popup[0]["id"]);
        }
        if case == "cancel-first" {
            assert!(
                position(cancel[0]) < position(outer[0]) && position(outer[0]) < position(allow[0])
            );
        } else {
            assert!(
                position(allow[0]) < position(cancel[0])
                    && position(source[0]) < position(outer[0])
            );
            if case == "after-dispatch" {
                assert!(position(native[0]) < position(cancel[0]));
            }
        }
        assert_eq!(rows("action.cancel").len(), dispatches, "{case}: {trace}");
        assert!(
            rows("action.result").is_empty(),
            "{case}: late native reply reached the waiter: {trace}"
        );
    }
}

#[tokio::test]
async fn approval_first_commits_the_edited_file_once() {
    check("approval-first", 1, false).await;
}
#[tokio::test]
async fn cancel_first_prevents_dispatch() {
    check("cancel-first", 0, false).await;
}
#[tokio::test]
async fn cancel_after_dispatch_detaches_without_rollback() {
    check("after-dispatch", 1, false).await;
}
#[tokio::test]
async fn approved_control_settles_to_the_model() {
    check("settles", 1, true).await;
}
