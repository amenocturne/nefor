use std::{fs, path::PathBuf, process::Stdio, time::Duration};

use serde_json::Value;

async fn check(case: &str, dispatches: usize, completes: bool, mode: &str) {
    // Use the identical fixture against a separately built, unmodified revision.
    let root =
        std::env::var_os("NEFOR_APPROVAL_ORACLE_ROOT").map_or_else(super::repo_root, PathBuf::from);
    let bin = std::env::var_os("NEFOR_APPROVAL_ORACLE_BIN").map_or_else(
        || {
            PathBuf::from(env!("CARGO_BIN_EXE_nefor-engine"))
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
        "MAG={}\nROOT={}\nBIN={}\nDIR={}\nCASE={case:?}\nMODE={mode:?}\n",
        json(mag_checkout::root()),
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
    let program = include_str!("program.mag");
    let read_only_program;
    let program = if case == "read-only" {
        read_only_program = program
            .replace("ToolApprovalPolicy.Default", "ToolApprovalPolicy.ReadOnly")
            .replace("[\"write_file\"]", "[\"write_file\", \"read_file\"]");
        &read_only_program
    } else {
        program
    };
    fs::write(dir.join("program.mag"), program).unwrap();
    fs::write(dir.join("edited.txt"), "seed").unwrap();
    if case == "read-only" {
        fs::write(dir.join("sibling.txt"), "read-only payload").unwrap();
    }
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
    let status = tokio::time::timeout(Duration::from_secs(30), engine.status()).await;
    let trace = fs::read_to_string(dir.join("trace.jsonl")).unwrap_or_default();
    assert!(
        matches!(status, Ok(Ok(s)) if s.success()),
        "{case} ({mode}): {status:?}\n{trace}\n{}",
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
    if case == "mixed" || case == "read-only" {
        check_mixed(mode, dir, &events, case == "read-only");
        return;
    }
    if case == "alternate-owner" {
        check_alternate_owner(dir, &events, &trace);
        return;
    }
    let popup = rows("chat.tool.permission_request");
    assert_eq!(popup.len(), 1, "{case}: {trace}");
    assert_eq!(
        popup[0]["args"]["path"],
        dir.join("edited.txt").to_str().unwrap()
    );
    assert_eq!(rows("mag.run_result").len(), 1, "{case}: {trace}");
    assert_eq!(
        rows("mag.run_result")[0]["status"],
        if completes {
            "completed"
        } else if case == "interrupt-first" {
            "failed"
        } else {
            "killed"
        },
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
    let source = rows("basic-tools.file.execute");
    let native = rows("basic-tools.write.result");
    let actions = rows("basic-tools.write.execute");
    assert!(rows("action.request").is_empty(), "{trace}");
    assert!(rows("capability.result").is_empty(), "{trace}");
    assert_eq!(
        rows("basic-tools.write.discard").len(),
        usize::from(case == "cancel-first"),
        "{trace}"
    );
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
    assert!(rows("basic-tools.tool.invoke").is_empty(), "{trace}");
    let cancel = rows("tool-gate.tool.cancel");
    let allow = rows("tool.permission_response");
    let verdict = rows("tool.file_allowed");
    assert!(rows("action.cancel").is_empty(), "{trace}");
    if completes {
        assert_eq!(outer.len(), 1, "{trace}");
        assert!(outer[0]["error"].is_null(), "{trace}");
    } else if case == "cancel-first" {
        assert_eq!(
            (cancel.len(), outer.len(), allow.len(), verdict.len()),
            (1, 1, 1, 0),
            "{trace}"
        );
        assert_eq!(outer[0]["error"], "tool invocation canceled", "{trace}");
        assert_eq!(cancel[0]["id"], popup[0]["id"]);
        assert_eq!(allow[0]["id"], popup[0]["id"]);
        assert!(
            position(cancel[0]) < position(outer[0]) && position(outer[0]) < position(allow[0])
        );
    } else {
        assert!(outer.is_empty(), "detached tool reply escaped: {trace}");
        assert_eq!((allow.len(), verdict.len()), (2, 1), "{trace}");
        assert_eq!(verdict[0]["id"], popup[0]["id"]);
        assert!(allow.iter().all(|body| body["id"] == popup[0]["id"]));
        if matches!(case, "approval-first" | "interrupt-first") {
            assert_eq!(cancel.len(), 1, "{trace}");
            assert_eq!(source[0]["subscribed"], false);
            assert!(
                position(allow[0]) < position(verdict[0])
                    && position(verdict[0]) < position(cancel[0])
            );
            assert!(position(rows("mag.run_result")[0]) < position(source[0]));
        } else {
            let detach = rows("basic-tools.file.detach");
            assert_eq!(detach.len(), 1, "{trace}");
            assert_eq!(source[0]["subscribed"], true);
            assert!(position(native[0]) < position(detach[0]));
        }
    }
}

#[tokio::test]
async fn approval_first_commits_the_edited_file_once() {
    check("approval-first", 1, false, "safe").await;
}
#[tokio::test]
async fn approval_first_survives_terminating_interrupt() {
    check("interrupt-first", 1, false, "safe").await;
}
#[tokio::test]
async fn cancel_first_prevents_dispatch() {
    check("cancel-first", 0, false, "safe").await;
}
#[tokio::test]
async fn cancel_after_dispatch_detaches_without_rollback() {
    check("after-dispatch", 1, false, "safe").await;
}
#[tokio::test]
async fn approved_control_settles_to_the_model() {
    check("settles", 1, true, "safe").await;
}

fn check_mixed(mode: &str, dir: &std::path::Path, events: &[Value], read_only: bool) {
    let rows = |kind: &str| {
        events
            .iter()
            .filter(|row| row["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let trace = || serde_json::to_string_pretty(events).unwrap();
    let manual = mode == "safe" && !read_only;
    let auto_refuses = mode == "auto" && !read_only;
    let actions = usize::from(!auto_refuses);
    for (kind, count) in [
        ("tool-gate.tool.invoke", 2),
        ("basic-tools.tool.prepare", 2),
        ("chat.tool.permission_request", if manual { 2 } else { 0 }),
        ("tool.permission_response", if manual { 2 } else { 0 }),
        ("basic-tools.file.execute", actions + usize::from(manual)),
        ("basic-tools.tool.invoke", 0),
        ("action.request", actions),
        ("capability.result", actions),
        ("action.result", if read_only { 0 } else { actions }),
        ("action.result.pending", if read_only { actions } else { 0 }),
        ("conversation.fact.recorded", 2),
        ("mag.run_result", 1),
        ("action.cancel", 0),
    ] {
        assert_eq!(rows(kind).len(), count, "{mode} {kind}: {}", trace());
    }
    let path = |name| dir.join(name).into_os_string().into_string().unwrap();
    let gate_calls = rows("tool-gate.tool.invoke");
    let outer = |name| {
        let wanted = path(name);
        &gate_calls
            .iter()
            .find(|row| row["args"]["path"] == wanted)
            .unwrap()["id"]
    };
    let position = |row: &Value| events.iter().position(|event| event == row).unwrap();
    let results = rows("tool.result");
    let result = |name| {
        let matches: Vec<_> = results
            .iter()
            .copied()
            .filter(|row| &row["id"] == outer(name))
            .collect();
        assert_eq!(matches.len(), 1, "{mode} {name}: {}", trace());
        matches[0]
    };
    let invalid = result("original.txt");
    let sibling = result("sibling.txt");
    let error = invalid["error"].as_str().unwrap();
    let refusal = if read_only {
        "approval policy is ReadOnly"
    } else {
        "new_string"
    };
    assert!(error.contains(refusal), "{mode}: {invalid}");
    if auto_refuses {
        assert!(sibling["error"]
            .as_str()
            .unwrap()
            .contains("auto mode refuses uncertain calls"));
    } else {
        let expected_action = if read_only { "read_file" } else { "write_file" };
        assert_eq!(rows("basic-tools.file.execute")[0]["name"], expected_action);
        assert!(sibling["error"].is_null(), "{mode}: {sibling}");
        assert_eq!(
            rows("action.request")[0]["args"]["path"],
            path("sibling.txt")
        );
    }
    if manual {
        let responses = rows("tool.permission_response");
        assert_eq!(&responses[1]["id"], outer("original.txt"));
        let invokes = rows("basic-tools.file.execute");
        assert_eq!(invokes[1]["args"]["path"], path("edited.txt"));
        assert_eq!(invokes[1]["args"]["new_string"], 42);
        assert!(
            position(sibling) < position(responses[1])
                && position(responses[1]) < position(invalid)
        );
    }
    assert_eq!(rows("mag.run_result")[0]["status"], "completed");
    if read_only {
        assert_eq!(
            fs::read_to_string(dir.join("sibling.txt")).unwrap(),
            "read-only payload"
        );
    } else if auto_refuses {
        assert!(!dir.join("sibling.txt").exists());
    } else {
        assert_eq!(
            fs::read_to_string(dir.join("sibling.txt")).unwrap(),
            "sibling content"
        );
    }
    assert_eq!(fs::read_to_string(dir.join("edited.txt")).unwrap(), "seed");
    assert!(!dir.join("original.txt").exists());
    let model = fs::read_to_string(dir.join("model.jsonl")).unwrap();
    let requests: Vec<Value> = model
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(requests.len(), 2, "{mode}: {model}");
    let feedback: Vec<_> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(feedback.len(), 2, "{mode}: {model}");
    assert_eq!(
        feedback[0]["tool_call_id"], "write-occurrence",
        "{mode}: {model}"
    );
    assert_eq!(
        feedback[1]["tool_call_id"], "sibling-occurrence",
        "{mode}: {model}"
    );
    assert!(
        feedback[0]["content"].to_string().contains(error),
        "{mode}: {model}"
    );
    assert!(
        feedback[1]["content"].to_string().contains(if read_only {
            "read-only payload"
        } else if auto_refuses {
            sibling["error"].as_str().unwrap()
        } else {
            "sibling.txt"
        }),
        "{mode}: {model}"
    );
}

#[tokio::test]
async fn safe_rejects_invalid_edit_after_sibling_settles() {
    check("mixed", 1, true, "safe").await;
}
#[tokio::test]
async fn auto_refuses_unsure_write_and_rejects_invalid_arguments() {
    check("mixed", 0, true, "auto").await;
}
#[tokio::test]
async fn yolo_runs_unsure_write_but_rejects_invalid_arguments() {
    check("mixed", 1, true, "yolo").await;
}

#[tokio::test]
async fn read_only_denies_write_and_runs_read_in_every_mode() {
    for mode in ["safe", "auto", "yolo"] {
        check("read-only", 1, true, mode).await;
    }
}

fn check_alternate_owner(dir: &std::path::Path, events: &[Value], trace: &str) {
    let rows = |kind: &str| {
        events
            .iter()
            .filter(|row| row["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let one = |kind: &str| {
        let matches = rows(kind);
        assert_eq!(matches.len(), 1, "{kind}: {trace}");
        matches[0]
    };
    assert_eq!(one("mag.run_result")["status"], "completed", "{trace}");
    let popup = one("chat.tool.permission_request");
    assert_eq!(
        one("conversation.fact.recorded")["event"]["kind"],
        "tool_result_recorded"
    );
    assert!(!dir.join("original.txt").exists());
    assert_eq!(
        fs::read_to_string(dir.join("edited.txt")).unwrap(),
        "seed+edited"
    );
    let outer: Vec<_> = rows("tool.result")
        .into_iter()
        .filter(|row| row["id"] == popup["id"])
        .collect();
    assert_eq!(outer.len(), 1, "{trace}");
    assert!(outer[0]["error"].is_null(), "{trace}");
    one("alternate-files.tool.prepare");
    assert_eq!(
        one("alternate-files.tool.invoke")["args"]["new_string"],
        "seed+edited"
    );
    for kind in [
        "basic-tools.tool.prepare",
        "basic-tools.file.execute",
        "tool.file_allowed",
        "action.request",
    ] {
        assert!(rows(kind).is_empty(), "{trace}");
    }
}

#[tokio::test]
async fn alternate_advertised_file_owner_keeps_legacy_route() {
    check("alternate-owner", 0, true, "safe").await;
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
