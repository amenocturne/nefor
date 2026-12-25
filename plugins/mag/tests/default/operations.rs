//! Operations: what a run adds to its graph each time an output has a value.

use std::slice::from_ref;

use serde_json::{json, Value};

use crate::graph::*;
use crate::graphs::{kinds, mag, of_kind, started, work};
use crate::program::{answer, Mag};

/// `agent`, which has been given "go", and an operation on its second output.
fn growing_run(factory: &str) -> Value {
    let agent = worker("agent");
    let program = program(
        from_ref(&agent),
        &[],
        &[message(&agent["input"], json!("go"))],
    );
    with_operation(program, growing(&agent["outputs"][1], factory))
}

fn started_error(mag: &Mag, program: &Value) -> String {
    mag.execute("test", "run", program, json!({})).unwrap_err()
}

#[test]
fn each_value_of_an_output_adds_a_template_to_the_graph() {
    let mag = mag();
    let agent = worker("agent");
    let go = message(&agent["input"], json!("go"));
    let program = program(from_ref(&agent), &[], &[go.clone(), go]);
    let program = with_operation(program, growing(&agent["outputs"][1], "grown"));
    let firings = started(&mag, &program);
    for (firing, name) in firings.iter().zip(["first", "second"]) {
        mag.done(&answer(firing, MID, json!(name)));
        let events = mag.take_events();
        assert_eq!(
            kinds(&events),
            [
                "mag.actor_idle",
                "mag.arrival",
                "mag.nodes_declared",
                "mag.actor_spawned",
                "mag.modification_applied",
                "mag.arrival",
                "mag.actor_ready",
                "mag.firing",
                "mag.actor_busy",
                "test.work",
            ][(firing == &firings[0]) as usize..]
        );
        let spawned = of_kind(&events, "mag.actor_spawned")[0];
        assert_eq!(spawned["id"], name);
        assert_eq!(spawned["spec"]["params"], json!({"label": "authored"}));
        let nodes = &of_kind(&events, "mag.nodes_declared")[0]["nodes"];
        assert_eq!(*nodes, json!([{"path": [name], "members": [name]}]));
        assert_eq!(of_kind(&events, "test.work")[0]["input"], name);
    }
}

#[test]
fn a_template_that_comes_to_nothing_new_fails_the_run() {
    let mag = mag();
    let firing = &started(&mag, &growing_run("grown"))[0];
    mag.done(&answer(firing, MID, json!("agent")));
    let error = mag.failure("run");
    assert!(error.contains("grow") && error.contains("agent"), "{error}");
    let events = mag.take_events();
    assert_eq!(of_kind(&events, "mag.modification_rejected").len(), 1);
    assert!(of_kind(&events, "mag.actor_spawned").is_empty());
}

/// `agent`, whose first word is the result, and a source that then triggers an
/// operation with `name`.
fn growing_at_the_end(name: &str) -> Value {
    let agent = worker("agent");
    let source = source("source", json!(name));
    let said = json!([step("Unit", string())]);
    let program = program(
        &[agent.clone(), source.clone()],
        &[route(&agent["outputs"][0], &source["input"], said)],
        &[message(&agent["input"], json!("go"))],
    );
    with_operation(program, growing(&source["outputs"][0], "grown"))
}

#[test]
fn a_run_completes_after_its_operations() {
    let mag = mag();
    let firing = &started(&mag, &growing_at_the_end("child"))[0];
    mag.done(&answer(firing, OUT, json!("done")));
    let events = mag.take_events();
    let place = |kind| {
        kinds(&events)
            .iter()
            .position(|known| *known == kind)
            .unwrap()
    };
    assert!(place("mag.actor_spawned") < place("mag.run_complete"));
    assert_eq!(mag.result("run")["value"], "done");
}

#[test]
fn an_operation_that_fails_takes_the_result_back() {
    let mag = mag();
    let firing = &started(&mag, &growing_at_the_end("agent"))[0];
    mag.done(&answer(firing, OUT, json!("done")));
    assert!(of_kind(&mag.take_events(), "mag.run_complete").is_empty());
    assert!(mag.failure("run").contains("grow"));
}

/// Two actors that name each other, with what a template can work out from the
/// value that triggered it.
#[test]
fn a_template_gets_ids_and_values_of_its_trigger() {
    let mag = mag();
    let (string, int) = (string(), int());
    let task = json!({"kind": "named", "name": "test.Task", "arguments": [], "body":
        {"kind": "record", "fields": [{"name": "index", "type": int}, {"name": "title", "type": string}]}});
    let agent = actor(
        "agent",
        "worker",
        &string,
        &[(OUT, string.clone()), (MID, task.clone())],
    );
    let existing = worker("existing");
    let expression = |name: &str, id: &str, ty: &Value, mut fields: Value| {
        fields["id"] = json!(id);
        fields["result_type"] = json!(type_id(ty));
        step(name, fields)
    };
    let slot = |slot: &str, id: &str, factory: &str, params: Value, bindings: Value| {
        json!({"slot": slot, "id": id, "factory": factory, "type_arguments": [],
            "params": packed(params), "input": slot_port(slot, IN, &string),
            "outputs": [slot_port(slot, OUT, &string)], "parameter_bindings": bindings})
    };
    let mut operation = growing(&agent["outputs"][1], "linked");
    operation["captures"] = json!({"prefix": {"semantic_type": string,
        "semantic_type_id": type_id(&string), "value": packed(json!("task-"))}});
    operation["expressions"] = json!([
        expression("Trigger", "task", &task, json!({})),
        expression(
            "Field",
            "index",
            &int,
            json!({"record": "task", "field": "index"})
        ),
        expression(
            "Field",
            "title",
            &string,
            json!({"record": "task", "field": "title"})
        ),
        expression(
            "IntToDecimalString",
            "number",
            &string,
            json!({"value": "index"})
        ),
        expression("Capture", "prefix", &string, json!({"capture": "prefix"})),
        expression(
            "ConcatStrings",
            "first",
            &string,
            json!({"values": ["prefix", "number"]})
        ),
        expression(
            "ConcatStrings",
            "second",
            &string,
            json!({"values": ["first", "title"]})
        ),
    ]);
    let template = &mut operation["template"];
    template["actors"] = json!([
        slot(
            "a",
            "first",
            "nefor.factory.linked",
            json!({"peer": "b", "label": "", "more": {"index": 0}}),
            json!([{"path": ["label"], "value": "title"}, {"path": ["more", "index"], "value": "index"}])
        ),
        slot(
            "b",
            "second",
            "nefor.factory.linked",
            json!({"peer": "a", "peers": ["b", "a"]}),
            json!([])
        ),
    ]);
    template["actor_reference_relocations"] = json!([
        {"actor": {"slot": "a"}, "path": ["peer"], "shape": "actor_id"},
        {"actor": {"slot": "b"}, "path": ["peer"], "shape": "actor_id"},
        {"actor": {"slot": "b"}, "path": ["peers"], "shape": "actor_id_list"},
    ]);
    let input = slot_port("a", IN, &string);
    let content = packed(json!({"kind": IN, "value": "as it is"}));
    let kept = json!({"constructor": "ExistingActorRef", "value": {"id": "existing"}});
    let mut to_existing = slot_port("a", IN, &string);
    to_existing["endpoint"] = kept;
    template["messages"] = json!([
        {"to": input, "transforms": [], "semantic_type": string, "semantic_type_id": type_id(&string),
            "content": step("Static", content)},
    ]);
    template["routes"] = json!([
        {"from": slot_port("a", OUT, &string), "to": slot_port("b", IN, &string), "transforms": []},
        {"from": slot_port("a", OUT, &string), "to": to_existing, "transforms": []},
    ]);
    template["nodes"] = json!([
        {"path": [step("TriggerPathSegment", json!({})), step("BoundPathSegment", json!({"value": "number"}))],
            "members": [{"slot": "a"}]},
        {"path": [step("FixedPathSegment", json!({"value": "others"}))], "members": [{"slot": "b"}]},
    ]);
    let program = program(
        &[agent.clone(), existing],
        &[],
        &[message(&agent["input"], json!("go"))],
    );
    let firing = &started(&mag, &with_operation(program, operation))[0];
    mag.done(&answer(firing, MID, json!({"index": 3, "title": "!"})));
    let events = mag.take_events();
    let spawned = of_kind(&events, "mag.actor_spawned").into_iter();
    let made: Vec<_> = spawned
        .map(|event| (event["id"].clone(), event["spec"]["params"].clone()))
        .collect();
    assert_eq!(
        made,
        [
            (
                json!("task-3"),
                json!({"peer": "task-3!", "label": "!", "more": {"index": 3}})
            ),
            (
                json!("task-3!"),
                json!({"peer": "task-3", "peers": ["task-3!", "task-3"]})
            ),
        ]
    );
    assert_eq!(
        of_kind(&events, "mag.nodes_declared")[0]["nodes"],
        json!([
            {"path": ["agent", "3"], "members": ["task-3"]},
            {"path": ["others"], "members": ["task-3!"]},
        ])
    );
    let firing = of_kind(&events, "test.work")[0];
    assert_eq!(
        (&firing["node_id"], &firing["input"]),
        (&json!("task-3"), &json!("as it is"))
    );
    mag.done(&answer(firing, OUT, json!("on")));
    let next: Vec<_> = work(&mag)
        .iter()
        .map(|firing| firing["node_id"].clone())
        .collect();
    assert_eq!(next, ["task-3!", "existing"]);
}

/// What an operation gets wrong is known before the run starts.
#[test]
fn a_program_with_a_wrong_operation_is_refused() {
    let mag = mag();
    let refused = |change: &dyn Fn(&mut Value), reason: &str| {
        let mut program = growing_run("grown");
        change(&mut program["program"]["operations"][0]);
        let error = started_error(&mag, &program);
        assert!(
            error.contains("operations[1]") && error.contains(reason),
            "{reason}: {error}"
        );
        assert!(mag
            .take_events()
            .iter()
            .all(|event| event["kind"] == "mag.error"));
    };
    let agent = worker("agent");
    refused(
        &|it| it["on"] = port("agent", "work.Elsewhere", &string()),
        "trigger",
    );
    refused(
        &|it| it["on"] = agent["outputs"][0].clone(),
        "result boundary",
    );
    refused(&|it| it["on"] = port("agent", MID, &int()), "trigger");
    let first =
        |it: &mut Value, field: &str, value: Value| it["template"]["actors"][0][field] = value;
    refused(
        &|it| first(it, "factory", json!("nefor.factory.worker")),
        "does not support templates",
    );
    refused(
        &|it| first(it, "factory", json!("nefor.factory.nobody")),
        "nobody",
    );
    refused(
        &|it| first(it, "factory", json!("nefor.factory.fixed")),
        "constraint",
    );
    refused(
        &|it| first(it, "factory", json!("nefor.factory.linked")),
        "relocation",
    );
    refused(&|it| first(it, "id", json!("that")), "that");
    let binding = |path: Value| json!([{"path": path, "value": "it"}]);
    refused(
        &|it| first(it, "parameter_bindings", binding(json!(["nowhere"]))),
        "parameter binding",
    );
    refused(
        &|it| {
            first(it, "params", packed(json!({"label": 1})));
            first(it, "parameter_bindings", binding(json!(["label"])));
        },
        "parameter binding",
    );
    refused(
        &|it| it["template"]["actors"][0]["input"] = slot_port("other", IN, &string()),
        "other",
    );
    refused(&|it| it["template"]["nodes"] = json!([]), "logical node");
    let twice = |it: &mut Value| {
        let actors = it["template"]["actors"].as_array_mut().unwrap();
        let mut second = actors[0].clone();
        second["slot"] = json!("second");
        second["input"] = slot_port("second", IN, &string());
        second["outputs"] = json!([slot_port("second", OUT, &string())]);
        actors.push(second);
    };
    refused(&twice, "duplicate");
    let relocations = json!([{"actor": {"slot": "slot"}, "path": ["label"], "shape": "actor_id"}]);
    refused(
        &|it| it["template"]["actor_reference_relocations"] = relocations.clone(),
        "relocation",
    );
}

#[test]
fn a_template_keeps_the_params_its_factory_fixes() {
    let mag = mag();
    let mut program = growing_run("fixed");
    let actor = &mut program["program"]["operations"][0]["template"]["actors"][0];
    actor["params"] = packed(json!({"fixed": false}));
    let firing = &started(&mag, &program)[0];
    mag.done(&answer(firing, MID, json!("child")));
    assert_eq!(work(&mag)[0]["params"], json!({"fixed": false}));
}
