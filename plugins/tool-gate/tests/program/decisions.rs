//! Whether a call runs.

use serde_json::{json, Value};

use crate::gate::{error, invoke, kinds, mode_changed, prepared, with, Gate};

/// The table in the README, as the source, the person and the caller see it.
#[test]
fn the_policy_the_mode_and_the_tools_answer_decide_every_call() {
    const READ_ONLY: &str = "your approval policy is ReadOnly and it writes";
    const AUTO: &str = "auto mode refuses uncertain calls: it writes";
    for (policy, mode, [safe, unsure, denied]) in [
        ("ReadOnly", "safe", ["run", READ_ONLY, READ_ONLY]),
        ("ReadOnly", "auto", ["run", READ_ONLY, READ_ONLY]),
        ("ReadOnly", "yolo", ["run", READ_ONLY, READ_ONLY]),
        ("Default", "safe", ["run", "ask", "it writes"]),
        ("Default", "auto", ["run", AUTO, "it writes"]),
        ("Default", "yolo", ["run", "run", "run"]),
    ] {
        let mut gate = Gate::in_mode(mode);
        for (decision, expected) in [("safe", safe), ("unsure", unsure), ("denied", denied)] {
            let case = format!("{policy}, {mode}, {decision}");
            let request = gate.call(&invoke(decision, "write_file", policy));
            assert_eq!(request["kind"], "files.tool.prepare", "{case}");
            let lines = gate.tell("files", &prepared(&request["id"], decision));
            let expected = match expected {
                "run" => vec![with(request, "kind", json!("files.tool.invoke"))],
                "ask" => vec![json!({
                    "kind": "chat.tool.permission_request", "id": decision, "tool": "write_file",
                    "args": {"path": "x"}, "approval_policy": policy, "reason": "it writes",
                })],
                reason => vec![
                    error(
                        decision,
                        &format!("tool `write_file` was not run: {reason}"),
                    ),
                    json!({"kind": "files.tool.cancel", "id": request["id"]}),
                ],
            };
            assert_eq!(lines, expected, "{case}");
        }
    }
}

/// The gate never stands in for a tool that did not decide.
#[test]
fn an_answer_without_a_decision_ends_the_call_in_every_mode() {
    let no_reason = "its source gave no reason for a decision that is not `safe`";
    let none = "its source answered without a decision";
    for mode in ["safe", "auto", "yolo"] {
        let mut gate = Gate::in_mode(mode);
        for (decision, reason, problem) in [
            (Value::Null, json!("x"), none),
            (json!(true), json!("x"), none),
            (
                json!("approve"),
                json!("x"),
                "its source answered with the unknown decision `approve`",
            ),
            (json!("unsure"), Value::Null, no_reason),
            (json!("denied"), json!(""), no_reason),
        ] {
            for policy in ["ReadOnly", "Default"] {
                let id = gate.call(&invoke("a", "write_file", policy))["id"].clone();
                let undecided = json!({"kind": "tool.prepared", "id": id,
                    "decision": decision, "reason": reason});
                let message = format!("tool `write_file` could not be decided: {problem}");
                assert_eq!(
                    gate.tell("files", &undecided),
                    [
                        error("a", &message),
                        json!({"kind": "files.tool.cancel", "id": id})
                    ]
                );
            }
        }
    }
}

#[test]
fn nothing_is_assumed_for_a_call_that_does_not_say() {
    let mut gate = Gate::in_mode("yolo");
    let no_policy = "tool.invoke requires `approval_policy`, the calling agent's policy: `ReadOnly` or `Default`";
    let no_name = "tool-gate.tool.invoke missing required string field `name`";
    for (field, value, message) in [
        ("name", json!(3), no_name),
        ("approval_policy", Value::Null, no_policy),
        ("approval_policy", json!("Rules"), no_policy),
        ("approval_policy", json!("readonly"), no_policy),
        ("approval_policy", json!(true), no_policy),
    ] {
        let call = with(invoke("a", "read_file", "Default"), field, value);
        assert_eq!(gate.call(&call), error("a", message));
    }
}

#[test]
fn a_tool_denied_on_the_command_line_runs_only_where_a_denied_call_does() {
    let mut gate = Gate::with_tools(&["--deny", "write_file", "--deny", "mag-apply"]);
    let setting = "the gate is configured to deny this tool";
    let read_only = format!("your approval policy is ReadOnly and {setting}");
    for mode in ["safe", "auto", "yolo"] {
        gate.set_mode(mode);
        for name in ["write_file", "mag-apply"] {
            for (policy, reason) in [("Default", setting), ("ReadOnly", &read_only)] {
                let first = gate.call(&invoke("a", name, policy));
                if (policy, mode) == ("Default", "yolo") {
                    assert!(first["kind"].as_str().unwrap().ends_with(".tool.prepare"));
                } else {
                    let message = format!("tool `{name}` was not run: {reason}");
                    assert_eq!(first, error("a", &message), "{mode}");
                }
            }
        }
        let other = gate.call(&invoke("b", "read_file", "Default"));
        assert_eq!(other["kind"], "files.tool.prepare");
    }

    // The mode that would run it ends before the tool says it is safe.
    let id = gate.call(&invoke("a", "write_file", "Default"))["id"].clone();
    gate.set_mode("safe");
    let lines = gate.tell("files", &prepared(&id, "safe"));
    assert_eq!(kinds(&lines), ["tool.result", "files.tool.cancel"]);
}

#[test]
fn a_mode_is_announced_each_time_it_is_set_and_an_unknown_one_is_ignored() {
    let mut gate = Gate::with_tools(&[]);
    for (mode, announced) in [
        ("yolo", "yolo"),
        ("auto", "auto"),
        ("auto", "auto"),
        ("safe", "safe"),
        ("yolo", "yolo"),
        ("normal", "safe"),
    ] {
        assert_eq!(gate.set_mode(mode), [mode_changed(announced)]);
    }
    assert!(gate.set_mode("wat").is_empty());
}
