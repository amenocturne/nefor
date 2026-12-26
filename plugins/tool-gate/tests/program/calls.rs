//! What the source and the caller say of a call.

use serde_json::json;

use crate::gate::{answer, error, unsure, with, Gate};

const PHASES: [&str; 3] = ["preparing", "asked", "running"];

/// A source may end a call at any time; what is said about it later finds nothing.
#[test]
fn a_result_reaches_the_caller_once_under_its_own_id() {
    let mut gate = Gate::with_tools(&[]);
    for phase in PHASES {
        let id = gate.call_at("a", phase);
        let other = gate.call_at("b", phase);
        let stream = json!({"kind": "tool.stream", "id": id, "stream": "stdout", "text": "t"});
        assert_eq!(
            gate.tell_one("files", &stream),
            with(stream, "id", json!("a"))
        );
        let result = json!({"kind": "tool.result", "id": id, "error": "e", "status": "failed"});
        assert_eq!(
            gate.tell_one("files", &result),
            json!({"kind": "tool.result", "id": "a", "error": "e", "status": "failed",
                "name": "write_file"})
        );
        for late in [result, unsure(&id), answer("a", "approve")] {
            assert!(gate.tell("files", &late).is_empty(), "{phase}: {late}");
        }
        assert!(gate.kill("a").is_empty(), "{phase}");
        assert_eq!(gate.kill("b")[0]["id"], other, "{phase}");
    }
}

#[test]
fn a_killed_call_ends_at_its_source_for_the_person_and_for_its_caller() {
    let mut gate = Gate::with_tools(&[]);
    for phase in PHASES {
        let id = gate.call_at("a", phase);
        let mut expected = vec![json!({"kind": "files.tool.cancel", "id": id})];
        if phase == "asked" {
            expected.push(json!({"kind": "chat.tool.permission_closed", "id": "a"}));
        }
        let was = if phase == "running" {
            "stopped"
        } else {
            "not run"
        };
        let message = format!("tool `write_file` was {was}: its caller was stopped");
        expected.push(error("a", &message));
        assert_eq!(gate.kill("a"), expected);
        let result = json!({"kind": "tool.result", "id": id, "output": "late"});
        for late in [result, unsure(&id), answer("a", "approve")] {
            assert!(gate.tell("files", &late).is_empty(), "{phase}: {late}");
        }
        assert!(gate.kill("a").is_empty(), "{phase}");
    }
}

/// So a call that got its answer "cancelled" has changed nothing.
#[test]
fn a_cancelled_call_is_refused_before_it_runs_or_goes_to_its_end() {
    let mut gate = Gate::with_tools(&[]);
    for phase in ["preparing", "asked"] {
        gate.call_at("a", phase);
        let refusal = "tool `write_file` was not run: the turn was cancelled";
        assert_eq!(gate.cancel("a").last(), Some(&error("a", refusal)));
    }
    let id = gate.call_at("a", "running");
    assert!(gate.cancel("a").is_empty());
    let result = json!({"kind": "tool.result", "id": id, "output": "done"});
    assert_eq!(gate.tell_one("files", &result)["output"], "done");
}

#[test]
fn a_receipt_is_requested_only_for_work_already_started() {
    let mut gate = Gate::with_tools(&[]);
    let stop = json!({"kind": "tool-gate.tool.cancel","id": "a", "request_receipt": true});
    for phase in ["preparing", "asked"] {
        let id = gate.call_at("a", phase);
        let replies = gate.tell("mag", &stop);
        assert_eq!(replies[0], json!({"kind":"files.tool.cancel", "id":id}));
        assert_eq!(replies.last().unwrap()["kind"], "tool.result");
        assert!(gate.tell("files", &unsure(&id)).is_empty());
    }
    let id = gate.call_at("a", "running");
    assert_eq!(
        gate.tell_one("mag", &stop),
        json!({"kind":"files.tool.receipt_requested","id":id})
    );
    let receipt = json!({"kind":"tool.result", "id":id, "completion_delivery":"async"});
    assert_eq!(gate.tell_one("files", &receipt)["id"], "a");
    assert!(gate.tell("mag", &stop).is_empty());
}

/// Nobody is left to read what the sources would still say.
#[test]
fn at_the_end_every_open_call_is_canceled() {
    let mut gate = Gate::with_tools(&["--file-tool-source", "files"]);
    let ids = PHASES.map(|phase| gate.call_at(phase, phase));
    // Lines that are no message are skipped.
    for line in [
        "",
        "{",
        "[]",
        "1",
        r#"{"from": "x"}"#,
        r#"{"from": 1, "body": {}}"#,
    ] {
        gate.write(line);
    }
    assert!(gate
        .tell("x", &json!({"kind": "of something else", "id": "a"}))
        .is_empty());
    let cancels = ids.map(|id| json!({"kind": "files.tool.cancel", "id": id}));
    assert_eq!(gate.finish(), cancels);
}
