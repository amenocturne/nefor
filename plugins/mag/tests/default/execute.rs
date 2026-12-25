//! Who a run is for.

use serde_json::{json, Value};

use crate::graphs::{mag, of_kind, one_worker};
use crate::program::{Event, Mag};

const LEAD: &str = "agentic-loop";
const WORKFLOWS: &str = "lead-workflow";

fn model() -> Value {
    json!({"provider": "mock", "model": "mock", "compaction_policy": {"kind": "Disabled"}})
}

/// The first line of a run that `from` has asked for, and the work it begins with.
fn begun(mag: &Mag, from: &str, run: &str, fields: Value) -> Result<(Event, Event), String> {
    let answer = mag.execute(from, run, &one_worker(), fields);
    let events = mag.take_events();
    if answer.is_err() {
        assert_eq!(events.len(), 1, "it has not started: {events:?}");
    }
    answer.map(|()| (events[0].clone(), of_kind(&events, "test.work")[0].clone()))
}

#[test]
fn a_run_acts_as_whom_its_source_may_act() {
    let mag = mag();
    let model = model();
    let lead = json!({"principal": "lead", "conversation_id": "talk", "model_snapshot": model});
    let subagent = json!({"principal": "subagent", "model_snapshot": model, "parent_run_id": "turn",
        "run_name": "the workflow"});

    let (run, work) = begun(&mag, LEAD, "turn", lead.clone()).unwrap();
    assert_eq!(
        (&run["principal"], &run["run_name"]),
        (&json!("lead"), &json!("turn"))
    );
    assert!(!run.contains_key("parent_run_id"));
    assert_eq!(
        work["context"],
        json!({"scope": "r1", "session_id": "mock-session",
        "conversation_id": "talk", "principal": "lead", "model_snapshot": model})
    );

    let (run, work) = begun(&mag, WORKFLOWS, "child", subagent.clone()).unwrap();
    assert_eq!(run["principal"], "subagent");
    assert_eq!(
        (&run["parent_run_id"], &run["run_name"]),
        (&json!("turn"), &json!("the workflow"))
    );
    assert_eq!(work["context"]["principal"], "subagent");
    assert_eq!(work["context"]["conversation_id"], "mock-session/child");

    for claim in [json!("lead"), json!("subagent"), json!(1)] {
        let (run, work) = begun(
            &mag,
            "someone",
            &format!("claims {claim}"),
            json!({"principal": claim}),
        )
        .unwrap();
        assert_eq!(
            (&run["principal"], &work["context"]["principal"]),
            (&json!("untrusted"), &json!("untrusted"))
        );
    }

    // Each of these is right for the other source.
    assert!(begun(&mag, WORKFLOWS, "as lead", lead.clone()).is_err());
    assert!(begun(&mag, LEAD, "as subagent", subagent.clone()).is_err());

    let refused = |from: &str, good: &Value, field: &str, value: Value| {
        let mut request = good.clone();
        request[field] = value;
        let run = format!("refused {field}");
        let error = begun(&mag, from, &run, request).expect_err(field);
        assert!(
            !mag.has_ended(&run),
            "a refusal is no end of a run: {error}"
        );
    };
    refused(LEAD, &lead, "principal", json!("subagent"));
    refused(LEAD, &lead, "principal", json!(null));
    refused(WORKFLOWS, &subagent, "principal", json!("lead"));
    refused(WORKFLOWS, &subagent, "principal", json!("untrusted"));
    refused(LEAD, &lead, "conversation_id", json!(null));
    refused(LEAD, &lead, "conversation_id", json!(""));
    refused(LEAD, &lead, "parent_run_id", json!("child"));
    refused(WORKFLOWS, &subagent, "parent_run_id", json!(""));
    refused(
        WORKFLOWS,
        &subagent,
        "parent_run_id",
        json!("refused parent_run_id"),
    );
    refused(WORKFLOWS, &subagent, "parent_run_id", json!(1));
    refused(LEAD, &lead, "session_id", json!(""));
    refused(LEAD, &lead, "session_id", json!(null));
    let mut without_model = subagent.clone();
    without_model
        .as_object_mut()
        .unwrap()
        .remove("model_snapshot");
    refused(WORKFLOWS, &without_model, "run_name", json!("x"));
}

#[test]
fn a_run_gets_an_id_when_it_has_none() {
    let mag = mag();
    let request =
        json!({"kind": "mag.execute", "id": "x", "session_id": "s", "artifact": one_worker()});
    let started = mag.tell("test", &request)[0].clone();
    assert!(started["run_id"].as_str().unwrap().starts_with("mag-run-"));
    assert_eq!(started["run_name"], started["run_id"]);
}

#[test]
fn only_a_program_can_run() {
    let mag = mag();
    let wrong = |field: &str, value: Value| {
        let mut program = one_worker();
        program[field] = value;
        program
    };
    for artifact in [
        json!({}),
        json!([]),
        wrong("format", json!("other")),
        wrong("version", json!(4)),
        wrong("program", json!({})),
    ] {
        assert!(
            mag.execute("test", "run", &artifact, json!({})).is_err(),
            "{artifact}"
        );
        assert_eq!(mag.take_events().len(), 1);
    }
}
