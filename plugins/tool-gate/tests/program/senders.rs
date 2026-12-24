//! Calls and approvals that come from elsewhere.

use serde_json::{json, Value};

use crate::gate::{answer, error, invoke, kinds, prepared, unsure, with, Gate};

#[test]
fn only_mag_says_which_run_a_call_belongs_to_and_it_must_fit_the_call() {
    let mut gate = Gate::with_tools(&[]);
    let call = with(
        invoke("r1/a", "mag-apply", "ReadOnly"),
        "invocation",
        json!({
            "session_id": "s", "run_id": "run", "run_scope": "r1", "actor_id": "worker",
            "capability_id": "r1/a", "principal": "subagent", "creator_policy": "ReadOnly",
        }),
    );
    assert_eq!(gate.call(&call)["kind"], "lead-workflow.tool.prepare");
    assert!(gate.tell("other", &call).is_empty());

    let wrong = |forged: Value| (forged, "Invalid MAG invocation provenance");
    let mut refused = vec![wrong(with(call.clone(), "invocation", Value::Null))];
    for (field, value) in [
        ("capability_id", json!("r1/b")),
        ("run_scope", json!("different")),
        ("run_scope", json!("r")),
        ("run_scope", json!("r1/a")),
        ("run_scope", json!("")),
        ("actor_id", json!("other")),
        ("session_id", json!("")),
        ("run_id", json!("")),
        ("principal", json!("root")),
        ("principal", Value::Null),
        ("creator_policy", json!("Default")),
        ("creator_policy", Value::Null),
    ] {
        let mut forged = call.clone();
        forged["invocation"][field] = value;
        refused.push(wrong(forged));
    }
    // Nothing in the message that the provenance could name.
    let mut from_nobody = with(call.clone(), "from", json!(""));
    from_nobody["invocation"]["actor_id"] = json!("");
    refused.push(wrong(from_nobody));
    let mut nothing_after_scope = with(call.clone(), "id", json!("r1/"));
    nothing_after_scope["invocation"]["capability_id"] = json!("r1/");
    refused.push(wrong(nothing_after_scope));
    let mut unknown_policy = with(call.clone(), "approval_policy", json!("Rules"));
    unknown_policy["invocation"]["creator_policy"] = json!("Rules");
    refused.push(wrong(unknown_policy));
    refused.push((
        with(call, "workflow_node", json!(false)),
        "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint",
    ));
    for (forged, message) in refused {
        let id = forged["id"].as_str().unwrap();
        assert_eq!(gate.call(&forged), error(id, message), "{forged}");
    }
}

#[test]
fn of_file_calls_only_the_next_one_of_mag_counts() {
    let mut gate = Gate::with_tools(&["--file-tool-source", "files"]);
    let call = |number: Value| {
        with(
            invoke("a", "write_file", "Default"),
            "file_approval",
            number,
        )
    };
    assert!(gate.tell("other", &call(json!(7))).is_empty());
    let id = gate.call(&call(json!(7)))["id"].clone();
    for number in [
        json!(7),
        json!(6),
        json!(0),
        json!(-8),
        json!("8"),
        Value::Null,
    ] {
        assert!(gate.tell("mag", &call(number)).is_empty());
    }
    assert!(gate.tell("other", &prepared(&id, "safe")).is_empty());
    let question = gate.tell("files", &unsure(&id));
    assert_eq!(kinds(&question), ["chat.tool.permission_request"]);
    assert_eq!(gate.call(&call(json!(8)))["kind"], "files.tool.prepare");
}

/// Here a config's own actor asks for one, which `lead-workflow` itself then refuses.
#[test]
fn only_its_source_and_the_person_decide_about_a_workflow() {
    let mut gate = Gate::with_tools(&[]);
    let own = gate.tell_one("my-actor", &invoke("w", "mag-apply", "Default"));
    assert!(gate.tell("other", &prepared(&own["id"], "safe")).is_empty());
    assert_eq!(gate.tell("lead-workflow", &unsure(&own["id"])).len(), 1);
    for from in ["other", "mag", "cli", "lead-workflow"] {
        assert!(
            gate.tell(from, &answer("w", "approve")).is_empty(),
            "{from}"
        );
    }
    for from in ["other", "mag"] {
        assert!(gate.tell(from, &answer("w", "deny")).is_empty(), "{from}");
    }
    let run = gate.tell_one("nefor-tui", &answer("w", "approve"));
    assert_eq!(run["kind"], "lead-workflow.tool.invoke");

    let next = gate.call(&invoke("w", "mag-apply", "Default"));
    gate.tell("lead-workflow", &unsure(&next["id"]));
    let refused = gate.tell("cli", &answer("w", "deny"));
    assert_eq!(
        kinds(&refused),
        ["tool.result", "lead-workflow.tool.cancel"]
    );
}
