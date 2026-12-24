//! File calls of a workflow, which MAG starts itself once they are allowed.

use serde_json::{json, Value};

use crate::gate::{answer, error, invoke, kinds, prepared, unsure, with, Gate};

fn file_call(id: &str, number: u64) -> Value {
    let call = invoke(id, "write_file", "Default");
    with(call, "file_approval", json!(number))
}

/// What the gate says when the source is unsure about a new file call.
fn ask(gate: &mut Gate, id: &str, number: u64) -> Vec<Value> {
    let request = gate.call(&file_call(id, number));
    assert_eq!(request["kind"], "files.tool.prepare");
    assert_eq!(request["file_approval_id"], id);
    gate.tell("files", &unsure(&request["id"]))
}

fn allowed(id: &str, path: &str) -> Value {
    json!({"kind": "tool.file_allowed", "id": id, "args": {"path": path}})
}

#[test]
fn a_file_call_is_decided_but_not_started() {
    let mut gate = Gate::with_tools(&["--file-tool-source", "files"]);
    let question = ask(&mut gate, "a", 1);
    assert_eq!(kinds(&question), ["chat.tool.permission_request"]);
    assert_eq!(
        gate.tell_one("nefor-tui", &answer("a", "approve")),
        allowed("a", "x")
    );
    ask(&mut gate, "b", 2);
    let approval = with(answer("b", "approve"), "args", json!({"path": "y"}));
    assert_eq!(gate.tell_one("nefor-tui", &approval), allowed("b", "y"));

    // MAG tells the source itself that a call is over.
    ask(&mut gate, "c", 3);
    let refusal = gate.tell_one("nefor-tui", &answer("c", "deny"));
    assert_eq!(refusal, error("c", "tool `write_file` denied by user"));
    ask(&mut gate, "d", 4);
    assert_eq!(
        kinds(&gate.cancel("d")),
        ["chat.tool.permission_closed", "tool.result"]
    );
    gate.set_mode("auto");
    assert_eq!(kinds(&ask(&mut gate, "e", 5)), ["tool.result"]);
    gate.set_mode("safe");
    ask(&mut gate, "f", 6);
    assert!(gate.finish().is_empty());
}

#[test]
fn only_a_numbered_call_of_a_file_tool_is_one() {
    let mut gate = Gate::with_tools(&["--file-tool-source", "files"]);
    let elsewhere = with(file_call("a", 1), "name", json!("mag-apply"));
    let request = gate.call(&elsewhere);
    assert!(request.get("file_approval_id").is_none());
    let run = gate.tell_one("lead-workflow", &prepared(&request["id"], "safe"));
    assert_eq!(run["kind"], "lead-workflow.tool.invoke");
    gate.call_at("b", "running");

    let mut no_file_source = Gate::with_tools(&[]);
    let request = no_file_source.call(&file_call("a", 1));
    let run = no_file_source.tell_one("files", &prepared(&request["id"], "safe"));
    assert_eq!(run["kind"], "files.tool.invoke");
}

#[test]
fn when_the_file_program_stops_its_questions_close_and_no_file_call_starts() {
    let mut gate = Gate::with_tools(&["--file-tool-source", "files"]);
    let not_judged = gate.call(&file_call("a", 1));
    ask(&mut gate, "b", 2);
    gate.call_at("other", "asked");
    let lost = |peer: &str| json!({"kind": "tool.file_source_lost", "dependency": peer});
    assert!(gate.tell("nefor-agent", &lost("other")).is_empty());
    assert_eq!(
        gate.tell_one("nefor-agent", &lost("files")),
        json!({"kind": "chat.tool.permission_closed", "id": "b"})
    );
    assert!(gate.tell("nefor-tui", &answer("b", "approve")).is_empty());
    let judged = prepared(&not_judged["id"], "safe");
    assert!(gate.tell("files", &judged).is_empty());
    assert_eq!(
        gate.call(&file_call("c", 3)),
        error("c", "File service unavailable before approval")
    );
    let run = gate.tell_one("nefor-tui", &answer("other", "approve"));
    assert_eq!(run["kind"], "files.tool.invoke");
}
