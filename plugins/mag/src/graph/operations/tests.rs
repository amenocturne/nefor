use std::path::PathBuf;

use super::*;
use serde_json::json;

struct AcceptingTopology;

impl TemplateTopology for AcceptingTopology {
    fn preflight(&self, _modification: &Value) -> Result<(), String> {
        Ok(())
    }
}

struct RecordingTopology(std::cell::RefCell<Vec<Value>>);

impl TemplateTopology for RecordingTopology {
    fn preflight(&self, modification: &Value) -> Result<(), String> {
        self.0.borrow_mut().push(modification.clone());
        Ok(())
    }
}

#[test]
fn delta_template_materialization_preserves_route_and_message_transforms() {
    let unit = json!({"kind": "primitive", "name": "Unit"});
    let local = json!({"constructor": "LocalActorRef", "value": {"slot": "worker"}});
    let port =
        |wire: &str| json!({"endpoint": local, "type": unit, "type_id": "Unit", "wire": wire});
    let operation = json!({
        "expressions": [{"constructor": "Trigger", "value": {"id": "trigger", "result_type": "String"}}],
        "captures": {},
        "template": {
            "types": {"Unit": unit},
            "actors": [{"slot": "worker", "id": "trigger", "factory": "stub", "type_arguments": [],
                "params": {}, "input": port("in"), "outputs": [port("out")], "parameter_bindings": []}],
            "routes": [{"from": port("out"), "to": port("in"),
                "transforms": [{"constructor": "Unit", "value": unit}]}],
            "messages": [{"to": port("in"), "transforms": [{"constructor": "Unit", "value": unit}],
                "semantic_type": unit, "semantic_type_id": "Unit",
                "content": {"constructor": "Static", "value": {"kind": "in"}}}],
            "nodes": [],
            "actor_reference_relocations": [],
        },
    });
    let delta = materialize(&operation, &json!("worker-1")).unwrap();
    assert_eq!(delta["actors"][0]["id"], "worker-1");
    assert_eq!(delta["routes"][0]["transforms"][0]["constructor"], "Unit");
    assert_eq!(delta["messages"][0]["transforms"][0]["constructor"], "Unit");
    assert_eq!(delta["messages"][0]["content"], json!({"kind": "in"}));
    assert!(delta.get("junctions").is_none());
    assert_eq!(
        delta["actors"][0]["input"]["endpoint"],
        json!({"constructor": "ActorEndpoint", "value": {"id": "worker-1"}})
    );
}

#[test]
fn materialized_route_ids_are_the_sorted_json_of_their_ports() {
    let port = |id: &str| {
        json!({"wire": "w", "type_id": "sha256:x", "type": {"name": "Unit", "kind": "primitive"},
            "endpoint": {"value": {"id": id}, "constructor": "ActorEndpoint"}})
    };
    assert_eq!(
        edge_id(&port("a"), &port("b")),
        concat!(
            r#"{"from":{"endpoint":{"constructor":"ActorEndpoint","value":{"id":"a"}},"#,
            r#""type":{"kind":"primitive","name":"Unit"},"type_id":"sha256:x","wire":"w"},"#,
            r#""to":{"endpoint":{"constructor":"ActorEndpoint","value":{"id":"b"}},"#,
            r#""type":{"kind":"primitive","name":"Unit"},"type_id":"sha256:x","wire":"w"}}"#
        )
    );
}

#[test]
fn materialize_binds_params_relocates_references_and_names_nodes() {
    let string = json!({"kind": "primitive", "name": "String"});
    let local = |slot: &str| json!({"constructor": "LocalActorRef", "value": {"slot": slot}});
    let port = |slot: &str, wire: &str| json!({"endpoint": local(slot), "type": string, "type_id": "S", "wire": wire});
    let actor = |slot: &str, id: &str, params: Value, bindings: Value| {
        json!({"slot": slot, "id": id, "factory": "stub", "type_arguments": [], "params": params,
            "input": port(slot, "in"), "outputs": [], "parameter_bindings": bindings})
    };
    let operation = json!({
        "captures": {"prefix": {"value": "run"}},
        "expressions": [
            {"constructor": "Trigger", "value": {"id": "t", "result_type": "R"}},
            {"constructor": "Field", "value": {"id": "index", "result_type": "I", "record": "t", "field": "index"}},
            {"constructor": "IntToDecimalString", "value": {"id": "index-text", "result_type": "S", "value": "index"}},
            {"constructor": "Capture", "value": {"id": "prefix", "result_type": "S", "capture": "prefix"}},
            {"constructor": "ConcatStrings", "value": {"id": "a-id", "result_type": "S", "values": ["prefix", "index-text"]}},
            {"constructor": "ConcatStrings", "value": {"id": "b-id", "result_type": "S", "values": ["a-id", "prefix"]}},
        ],
        "template": {
            "types": {},
            "actors": [
                actor("a", "a-id", json!({"config": {"label": "old"}, "peer": "b"}),
                    json!([{"path": ["config", "label"], "value": "index-text"}])),
                actor("b", "b-id", json!({"peers": ["a", "b"]}), json!([])),
            ],
            "routes": [],
            "messages": [{"to": port("a", "in"), "transforms": [], "semantic_type": string,
                "semantic_type_id": "S", "content": {"constructor": "Expression", "value": "prefix"}}],
            "nodes": [{"path": [
                {"constructor": "FixedPathSegment", "value": {"value": "workers"}},
                {"constructor": "BoundPathSegment", "value": {"value": "index-text"}}],
                "members": [{"slot": "a"}, {"slot": "b"}]}],
            "actor_reference_relocations": [
                {"actor": {"slot": "a"}, "path": ["peer"], "shape": "actor_id"},
                {"actor": {"slot": "b"}, "path": ["peers"], "shape": "actor_id_list"},
            ],
        },
    });
    let delta = materialize(&operation, &json!({"index": 3})).unwrap();
    assert_eq!(delta["actors"][0]["id"], "run3");
    assert_eq!(delta["actors"][1]["id"], "run3run");
    assert_eq!(
        delta["actors"][0]["params"],
        json!({"config": {"label": "3"}, "peer": "run3run"})
    );
    assert_eq!(
        delta["actors"][1]["params"],
        json!({"peers": ["run3", "run3run"]})
    );
    assert_eq!(delta["types"], json!({"S": string}));
    assert_eq!(
        delta["messages"][0]["content"],
        json!({"kind": "in", "value": "run"})
    );
    assert_eq!(
        delta["nodes"],
        json!([{"path": ["workers", "3"], "members": ["run3", "run3run"]}])
    );
    assert_eq!(delta["kills"], json!([]));
}

#[test]
fn an_integer_parameter_fits_the_range_of_int() {
    assert_eq!(as_integer(&json!(3.0)), Some(3));
    assert_eq!(as_integer(&json!(1.5)), None);
    assert_eq!(as_integer(&json!(1e300)), None);
    assert_eq!(as_integer(&json!(9_223_372_036_854_775_808_u64)), None);
}

#[test]
fn materialize_rejects_duplicate_ids() {
    let local = json!({"constructor": "LocalActorRef", "value": {"slot": "a"}});
    let port = json!({"endpoint": local, "type_id": "S", "wire": "in"});
    let actor = |slot: &str| {
        json!({"slot": slot, "id": "t", "factory": "stub", "type_arguments": [], "params": {},
            "input": port, "outputs": [], "parameter_bindings": []})
    };
    let operation = json!({
        "captures": {},
        "expressions": [{"constructor": "Trigger", "value": {"id": "t", "result_type": "S"}}],
        "template": {"types": {}, "actors": [actor("a"), actor("b")], "routes": [], "messages": [],
            "nodes": [], "actor_reference_relocations": []},
    });
    assert_eq!(
        materialize(&operation, &json!("same")).unwrap_err(),
        "materialized endpoint id is absent or duplicate same"
    );
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn compile_dynamic_tasks(registry: &Registry) -> Value {
    let root = manifest().join("tests/fixtures/lead-turn");
    let source = std::fs::read_to_string(root.join("dynamic-tasks.mag")).unwrap();
    mag::compile(
        mag::CompileRequest {
            source: &source,
            source_dir: &root,
            inputs: json!({"factory_contracts": registry.contracts()}),
            module_roots: &[
                crate::mag_checkout::root().join("lib"),
                manifest().join("../../mag/lib"),
                manifest().join("../../examples/nefor-agent/mag/lib"),
            ],
            options: mag::CompilerOptions::default(),
        },
        None,
    )
    .map(|artifact| unpacked(&artifact))
    .unwrap()
}

/// The compiler packs authored values (`{"$mag": "packed-value", "value": ...}`);
/// the host unpacks them before the runtime sees a program.
fn unpacked(value: &Value) -> Value {
    match value {
        Value::Object(fields)
            if fields.len() == 2 && fields.get("$mag") == Some(&json!("packed-value")) =>
        {
            unpacked(&fields["value"])
        }
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), unpacked(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unpacked).collect()),
        other => other.clone(),
    }
}

/// A value conforming to `descriptor`, built from the leaves a test needs.
fn sample(descriptor: &Value, strings: &dyn Fn(&str) -> Option<Value>, field: &str) -> Value {
    match descriptor["kind"].as_str() {
        Some("named") => sample(&descriptor["body"], strings, field),
        Some("record") => Value::Object(
            descriptor["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    let name = f["name"].as_str().unwrap();
                    (name.to_owned(), sample(&f["type"], strings, name))
                })
                .collect(),
        ),
        Some("list") => json!([]),
        Some("primitive") => match descriptor["name"].as_str() {
            Some("Int") => strings(field).unwrap_or(json!(0)),
            Some("String") => strings(field).unwrap_or(json!(field)),
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}

#[test]
fn dynamic_operations_current_behavior_item_delta() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/dynamic-operations-current-behavior.json"
    ))
    .unwrap();
    let registry = Registry::testing().unwrap();
    let artifact = compile_dynamic_tasks(&registry);
    let program = &artifact["program"];
    let topology = RecordingTopology(Default::default());
    let checked = preflight(
        &program["initial"],
        &program["operations"],
        &registry,
        &topology,
    )
    .unwrap();
    assert_eq!(checked.len(), 1);
    assert_eq!(topology.0.borrow().len(), 1);
    let operation = &checked[0];
    assert_eq!(operation["id"], "expand.expand");

    let expected = &fixture["item_delta"];
    for index in [0_i64, 1] {
        let trigger = sample(
            &operation["on"]["type"],
            &|field| match field {
                "index" => Some(json!(index)),
                "collection" => Some(json!("collection-6")),
                _ => None,
            },
            "value",
        );
        let delta = materialize(operation, &trigger).unwrap();
        let actors = delta["actors"].as_array().unwrap();
        let slot_of = |id: &Value| {
            expected["actors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|actor| actor["slot"].as_str().unwrap())
                .filter(|slot| id.as_str().is_some_and(|id| id.contains(slot)))
                .max_by_key(|slot| slot.len())
        };
        assert_eq!(actors.len(), expected["actors"].as_array().unwrap().len());
        for (actor, wanted) in actors.iter().zip(expected["actors"].as_array().unwrap()) {
            let id = actor["id"].as_str().unwrap();
            assert!(id.contains(wanted["slot"].as_str().unwrap()), "{id}");
            assert!(id.ends_with(&format!(":{index}")), "{id}");
            assert_eq!(actor["factory"], wanted["factory"]);
            assert_eq!(actor["params"]["system"], wanted["system"]);
        }
        let inbox = actors
            .iter()
            .find(|a| slot_of(&a["id"]) == Some("worker.inbox"))
            .unwrap();
        assert_eq!(inbox["params"]["one_shot"], true);
        let result = actors
            .iter()
            .find(|a| slot_of(&a["id"]) == Some("traverse.result"))
            .unwrap();
        assert_eq!(result["params"]["index"], index);
        assert!(result["params"]["collection"]
            .as_str()
            .is_some_and(|collection| !collection.is_empty()));

        let routes = delta["routes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|route| {
                (
                    slot_of(&route["from"]["endpoint"]["value"]["id"]),
                    route["from"]["wire"].as_str(),
                    slot_of(&route["to"]["endpoint"]["value"]["id"]),
                    route["to"]["wire"].as_str(),
                )
            })
            .collect::<Vec<_>>();
        for route in expected["routes"].as_array().unwrap() {
            let wanted = (
                route["from"].as_str(),
                route["from_wire"].as_str(),
                route["to"].as_str(),
                route["to_wire"].as_str(),
            );
            assert!(
                routes.contains(&wanted),
                "missing route {wanted:?} in {routes:?}"
            );
        }
        for route in delta["routes"].as_array().unwrap() {
            assert_eq!(route["id"], edge_id(&route["from"], &route["to"]));
        }

        let entry = actors
            .iter()
            .find(|a| slot_of(&a["id"]) == Some("worker.entry"))
            .unwrap();
        assert_eq!(entry["input"]["wire"], expected["message"]["kind"]);
        let messages = delta["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["to"]["endpoint"]["value"]["id"], entry["id"]);
        assert_eq!(messages[0]["content"]["kind"], entry["input"]["wire"]);
        for actor in actors {
            for port in std::iter::once(&actor["input"]).chain(actor["outputs"].as_array().unwrap())
            {
                let id = port["type_id"].as_str().unwrap();
                assert_eq!(
                    delta["types"][id], port["type"],
                    "every port type is declared"
                );
            }
        }
    }
}

#[test]
fn shipped_dynamic_template_passes_the_real_topology_check() {
    let registry = Registry::testing().unwrap();
    let artifact = compile_dynamic_tasks(&registry);
    let program = &artifact["program"];
    let topology = super::super::topology::Topology::new();
    let checked = preflight(
        &program["initial"],
        &program["operations"],
        &registry,
        &topology,
    )
    .unwrap();
    assert_eq!(checked.len(), 1);
}

#[test]
fn preflight_rejects_a_trigger_outside_the_initial_outputs() {
    let registry = Registry::testing().unwrap();
    let artifact = compile_dynamic_tasks(&registry);
    let program = &artifact["program"];
    let mut operations = program["operations"].clone();
    operations[0]["on"]["wire"] = json!("nefor.dynamic.Elsewhere");
    assert_eq!(
        preflight(
            &program["initial"],
            &operations,
            &registry,
            &AcceptingTopology
        )
        .unwrap_err(),
        "program.operations[1] trigger is not an initial endpoint output"
    );
    let mut operations = program["operations"].clone();
    operations[0]["extra"] = json!(true);
    assert_eq!(
        preflight(
            &program["initial"],
            &operations,
            &registry,
            &AcceptingTopology
        )
        .unwrap_err(),
        "program.operations[1] has unknown field extra"
    );
    let mut operations = program["operations"].clone();
    operations
        .as_array_mut()
        .unwrap()
        .push(program["operations"][0].clone());
    assert_eq!(
        preflight(
            &program["initial"],
            &operations,
            &registry,
            &AcceptingTopology
        )
        .unwrap_err(),
        "program.operations[2] id is absent or duplicate"
    );
    assert_eq!(
        preflight(
            &program["initial"],
            &json!({"a": 1}),
            &registry,
            &AcceptingTopology
        )
        .unwrap_err(),
        "program.operations must be a dense list"
    );
}

#[test]
fn preflight_reports_topology_rejections_under_the_operation_label() {
    struct Rejecting;
    impl TemplateTopology for Rejecting {
        fn preflight(&self, _modification: &Value) -> Result<(), String> {
            Err("route does not type-check".into())
        }
    }
    let registry = Registry::testing().unwrap();
    let artifact = compile_dynamic_tasks(&registry);
    let program = &artifact["program"];
    assert_eq!(
        preflight(
            &program["initial"],
            &program["operations"],
            &registry,
            &Rejecting
        )
        .unwrap_err(),
        "program.operations[1]: route does not type-check"
    );
}
