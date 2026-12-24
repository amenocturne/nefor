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
        assert!(gate.cancel("a").is_empty(), "{phase}");
        assert_eq!(gate.cancel("b")[0]["id"], other, "{phase}");
    }
}

#[test]
fn a_canceled_call_ends_at_its_source_for_the_person_and_for_its_caller() {
    let mut gate = Gate::with_tools(&[]);
    for phase in PHASES {
        let id = gate.call_at("a", phase);
        let mut expected = vec![json!({"kind": "files.tool.cancel", "id": id})];
        if phase == "asked" {
            expected.push(json!({"kind": "chat.tool.permission_closed", "id": "a"}));
        }
        expected.push(error("a", "tool invocation canceled"));
        assert_eq!(gate.cancel("a"), expected);
        let result = json!({"kind": "tool.result", "id": id, "output": "late"});
        for late in [result, unsure(&id), answer("a", "approve")] {
            assert!(gate.tell("files", &late).is_empty(), "{phase}: {late}");
        }
        assert!(gate.cancel("a").is_empty(), "{phase}");
    }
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
