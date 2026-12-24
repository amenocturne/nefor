//! What the person's answer does.

use serde_json::{json, Value};

use crate::gate::{answer, error, invoke, kinds, prepared, unsure, with, Gate};

/// The source runs the call it prepared, with all the caller said about it. A field the gate
/// does not know stays behind: a source could take it for the gate's own word.
#[test]
fn what_the_caller_sent_reaches_the_source_and_an_approval_may_replace_the_arguments() {
    let mut gate = Gate::with_tools(&[]);
    let invocation = json!({
        "session_id": "s", "run_id": "run", "run_scope": "r1", "actor_id": "worker",
        "capability_id": "r1/a", "principal": "lead", "creator_policy": "Default",
    });
    let allowlist = json!(["mag-apply"]);
    let call = invoke("r1/a", "mag-apply", "Default");
    let call = with(call, "allowlist", allowlist.clone());
    let call = with(call, "operator_ingress", json!(true));
    let request = gate.call(&with(call, "invocation", invocation.clone()));
    assert_eq!(
        request,
        json!({
            "kind": "lead-workflow.tool.prepare", "id": request["id"], "caller_id": "r1/a",
            "from": "worker", "invocation": invocation, "allowlist": allowlist,
            "approval_policy": "Default", "name": "mag-apply", "args": {"path": "x"},
        })
    );
    assert_ne!(request["id"], "r1/a");
    assert_eq!(
        gate.tell_one("lead-workflow", &unsure(&request["id"])),
        json!({
            "kind": "chat.tool.permission_request", "id": "r1/a", "tool": "mag-apply",
            "args": {"path": "x"}, "approval_policy": "Default", "reason": "it writes",
            "allowlist": allowlist,
        })
    );
    let approval = with(answer("r1/a", "approve"), "args", json!({"path": "y"}));
    let run = with(request, "kind", json!("lead-workflow.tool.invoke"));
    assert_eq!(
        gate.tell_one("nefor-tui", &approval),
        with(run, "args", json!({"path": "y"}))
    );
    assert!(gate.tell("nefor-tui", &approval).is_empty());

    let mut bare = invoke("b", "write_file", "Default");
    bare.as_object_mut().unwrap().remove("args");
    assert_eq!(gate.call(&bare)["args"], json!({}));
}

/// An approval counts for one call: the next one is asked about again.
#[test]
fn only_approve_approves_and_a_refusal_says_why() {
    let mut gate = Gate::with_tools(&[]);
    let by_user = "tool `write_file` denied by user";
    for (decision, reason, message) in [
        (json!("deny"), Value::Null, by_user),
        (json!("deny"), json!(""), by_user),
        (
            json!("deny"),
            json!("not here"),
            "tool `write_file` denied: not here",
        ),
        (json!("yes"), Value::Null, by_user),
        (json!("Approve"), Value::Null, by_user),
        (json!(true), Value::Null, by_user),
        (Value::Null, Value::Null, by_user),
    ] {
        gate.call_at("earlier", "running");
        let id = gate.call_at("a", "asked");
        let refusal = json!({"kind": "tool.permission_response", "id": "a",
            "decision": decision, "reason": reason});
        assert_eq!(
            gate.tell("nefor-tui", &refusal),
            [
                error("a", message),
                json!({"kind": "files.tool.cancel", "id": id})
            ]
        );
    }
}

/// No answer runs a call that the tool has not judged, or one that is not there.
#[test]
fn an_approval_without_a_question_does_nothing() {
    let mut gate = Gate::with_tools(&[]);
    let id = gate.call_at("a", "preparing");
    for name in ["a", "b", id.as_str().unwrap()] {
        assert!(gate.tell("nefor-tui", &answer(name, "approve")).is_empty());
    }
    assert_eq!(
        gate.tell("files", &unsure(&id)).len(),
        1,
        "still to be judged"
    );
}

/// A source answers a prepare request once. What it says later cannot run a call the person is
/// still asked about, or run one twice.
#[test]
fn a_second_answer_of_the_source_moves_nothing() {
    let mut gate = Gate::with_tools(&[]);
    for phase in ["asked", "running"] {
        let id = gate.call_at(phase, phase);
        assert!(gate.tell("files", &prepared(&id, "safe")).is_empty());
        assert_eq!(gate.cancel(phase)[0]["id"], id, "{phase}: still open");
    }
}

#[test]
fn an_answer_belongs_to_the_question_shown_last_when_a_caller_repeats_its_id() {
    let mut gate = Gate::with_tools(&[]);
    // With ten calls, the later id is not the later one by letters.
    for _ in 0..8 {
        gate.call_at("earlier", "preparing");
    }
    let replaced = gate.call_at("a", "asked");
    let shown = gate.call_at("a", "asked");
    let approval = answer("a", "approve");
    assert_eq!(gate.tell_one("nefor-tui", &approval)["id"], shown);
    assert!(gate.tell("nefor-tui", &approval).is_empty());
    assert!(gate.tell("files", &prepared(&replaced, "safe")).is_empty());
    // It can still end.
    let result = json!({"kind": "tool.result", "id": replaced, "output": "o"});
    assert_eq!(gate.tell_one("files", &result)["id"], "a");
    assert_eq!(
        kinds(&gate.cancel("a")),
        ["files.tool.cancel", "tool.result"]
    );
}
