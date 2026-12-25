//! Who a run is for, and what a request to start one can change in its program.

use serde_json::{json, Value};

use crate::graph::*;
use crate::graphs::{mag, of_kind, one_worker, started, work};
use crate::program::{answer, Event, Mag};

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
    let change = delta(&[], &[], &[], &[]);
    for artifact in [
        json!({}),
        json!([]),
        wrong("format", json!("other")),
        wrong("version", json!(3)),
        wrong("kind", json!("delta")),
        wrong("program", json!({})),
        change,
    ] {
        assert!(
            mag.execute("test", "run", &artifact, json!({})).is_err(),
            "{artifact}"
        );
        assert_eq!(mag.take_events().len(), 1);
    }
}

fn models() -> Mag {
    let mut nodes = workers();
    for name in ["model-turn", "model-prompt", "structured-turn"] {
        let mut model = nodes[1].clone();
        model["name"] = json!(name);
        nodes.push(model);
    }
    Mag::with(&nodes, &[])
}

/// A model, a worker, and an operation that makes another model.
fn program_of_models() -> Value {
    let model = actor(
        "model",
        "model-turn",
        &string(),
        &[(OUT, string()), (MID, string())],
    );
    let other = worker("other");
    let program = program(
        &[model.clone(), other.clone()],
        &[],
        &[
            message(&model["input"], json!("go")),
            message(&other["input"], json!("go")),
        ],
    );
    with_operation(program, growing(&model["outputs"][1], "model-prompt"))
}

const MODEL: &str = "actor:5:model";
const OTHER: &str = "actor:5:other";
const GROWN: &str = "operation:4:grow:template:4:slot";

/// The request of the lead for a run with an overlay.
fn lead_with(overlay: &Value) -> Value {
    json!({"principal": "lead", "conversation_id": "talk", "params_overlay": overlay})
}

#[test]
fn only_those_who_run_agents_overlay_a_program() {
    let mag = models();
    let overlay = json!({MODEL: {"system": "be kind"}});
    let error = mag
        .execute("someone", "run", &program_of_models(), lead_with(&overlay))
        .unwrap_err();
    assert!(error.contains("params_overlay"), "{error}");
    assert!(!mag.has_ended("run"));
}

#[test]
fn an_overlay_changes_params_of_the_actors_it_names() {
    let mag = models();
    let overlay = json!({
        MODEL: {"system": "be kind", "more": 1}, OTHER: {"label": "new"}, GROWN: {"label": "grown"},
        "actor:6:nobody": {"label": "x"}, "other": {"label": "not an address"},
    });
    let program = program_of_models();
    mag.execute(LEAD, "run", &program, lead_with(&overlay))
        .unwrap();
    let firings = work(&mag);
    assert_eq!(
        firings[0]["params"],
        json!({"system": "be kind", "more": 1})
    );
    assert_eq!(firings[1]["params"], json!({"label": "new"}));
    mag.done(&answer(&firings[0], MID, json!("child")));
    assert_eq!(work(&mag)[0]["params"], json!({"label": "grown"}));

    mag.kill("run");
    mag.take_events();
    assert_eq!(started(&mag, &program).len(), 2);
}

#[test]
fn an_overlay_of_a_kept_program_is_only_for_its_run() {
    let mag = models();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("main.mag"),
        "artifact(read_json(\"p.json\"))",
    )
    .unwrap();
    std::fs::write(
        project.path().join("p.json"),
        program_of_models().to_string(),
    )
    .unwrap();
    let kept = mag.compile(json!({"kind": "mag.load", "source_dir": project.path(), "entry": "main.mag", "keep": true}));
    let params = |run: &str, overlay: Value| {
        let mut request = lead_with(&overlay);
        request["kind"] = json!("mag.execute");
        request["run_id"] = json!(run);
        request["session_id"] = json!("s");
        request["kept"] = kept["hash"].clone();
        let events = mag.tell(LEAD, &request);
        of_kind(&events, "test.work")[1]["params"].clone()
    };
    assert_eq!(
        params("a", json!({OTHER: {"label": "new"}})),
        json!({"label": "new"})
    );
    assert_eq!(params("b", json!({})), json!({}));
}

/// The compiler has derived these from the types of the workflow.
#[test]
fn an_overlay_leaves_what_the_types_say() {
    let mag = models();
    let refused = |factory: &str, param: &str| {
        let mut program = program_of_models();
        program["program"]["initial"]["actors"][0]["factory"] =
            json!(format!("nefor.factory.{factory}"));
        let overlay = json!({MODEL: {param: "other"}});
        let error = mag
            .execute(LEAD, "run", &program, lead_with(&overlay))
            .unwrap_err();
        assert!(
            error.contains("protected") && error.contains(param),
            "{error}"
        );
    };
    for factory in ["model-turn", "model-prompt", "structured-turn"] {
        refused(factory, "model_profile");
    }
    for param in ["schema", "output_type", "error_type", "provider_error_type"] {
        refused("structured-turn", param);
    }
}

/// Someone has judged a workflow by its program.
#[test]
fn an_overlay_of_a_judged_workflow_only_tells_a_model_more() {
    let mag = models();
    let workflow = |overlay: Value| {
        let fields =
            json!({"principal": "subagent", "model_snapshot": model(), "params_overlay": overlay});
        let answer = mag.execute(WORKFLOWS, "run", &program_of_models(), fields);
        mag.kill("run");
        mag.take_events();
        answer
    };
    workflow(json!({MODEL: {"system": "a"}, GROWN: {"system": "b"}})).unwrap();
    for more in [
        json!({OTHER: {"system": "a"}}),
        json!({MODEL: {"system": 1}}),
        json!({MODEL: {"system": "a", "label": "b"}}),
        json!({MODEL: {"tools": ["shell"]}}),
        json!({MODEL: {}}),
        json!({GROWN: {"label": "b"}}),
        json!({"actor:6:nobody": {"system": "a"}}),
        json!({MODEL: "a"}),
    ] {
        let error = workflow(more.clone()).expect_err(&more.to_string());
        assert!(error.contains("system text"), "{error}");
    }
}
