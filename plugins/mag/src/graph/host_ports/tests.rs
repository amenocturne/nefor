use std::collections::HashMap;

use super::*;
use crate::graph::inventory::NoHooks;
use serde_json::json;

fn packet_type() -> Value {
    json!({"kind": "product", "items": [
        {"kind": "primitive", "name": "Int"}, {"kind": "primitive", "name": "String"}]})
}

fn port(id: &str) -> Value {
    let descriptor = packet_type();
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": id}},
        "wire": WIRE, "type_id": semantic::id(&descriptor).unwrap(), "type": descriptor})
}

fn host_port(id: &str, name: &str, direction: &str) -> Value {
    json!({"id": id, "factory": "nefor.factory.host-port", "type_arguments": [],
        "params": {"name": name, "direction": direction},
        "input": port(id), "outputs": [port(id)]})
}

#[test]
fn compile_checks_names_packets_and_ownership() {
    let ports = compile(&json!([
        host_port("in", "requests", "input"),
        host_port("out", "answers", "outcome")
    ]))
    .unwrap();
    assert!(ports.is_member("in") && ports.is_member("out"));
    assert_eq!(
        compile(&json!([
            host_port("a", "x", "input"),
            host_port("b", "x", "outcome")
        ]))
        .unwrap_err(),
        "duplicate host port name: x"
    );
    assert_eq!(
        compile(&json!([host_port("a", "x", "sideways")])).unwrap_err(),
        "invalid host port declaration"
    );
    let mut foreign = host_port("a", "x", "input");
    foreign["input"] = port("other");
    foreign["outputs"] = json!([port("other")]);
    assert_eq!(
        compile(&json!([foreign])).unwrap_err(),
        "host port input endpoint must belong to its own actor: x"
    );
    let mut untyped = host_port("a", "x", "input");
    untyped["input"]["type"] = json!({"kind": "primitive", "name": "String"});
    assert_eq!(
        compile(&json!([untyped])).unwrap_err(),
        "host port needs a matching nefor.host.Packet input and output: x"
    );
    assert!(compile(&json!([{"id": "plain", "factory": "stub"}]))
        .unwrap()
        .members
        .is_empty());
}

#[test]
fn bind_requires_a_binding_exactly_when_ports_exist() {
    let mut ports = compile(&json!([host_port("in", "requests", "input")])).unwrap();
    let error = "host ports and a non-empty host_binding must be supplied together";
    assert_eq!(ports.bind(None).unwrap_err(), error);
    assert_eq!(ports.bind(Some("")).unwrap_err(), error);
    assert!(ports.bind(Some("binding")).is_ok());
    let mut none = compile(&json!([])).unwrap();
    assert_eq!(none.bind(Some("binding")).unwrap_err(), error);
    assert!(none.bind(None).is_ok());
}

#[test]
fn admit_accepts_packets_in_occurrence_order() {
    let actors = json!([
        host_port("in", "requests", "input"),
        host_port("out", "answers", "outcome")
    ]);
    let mut ports = compile(&actors).unwrap();
    ports.bind(Some("binding")).unwrap();
    let mut inventory = Inventory::new(None);
    inventory
        .apply(
            &json!({"actors": actors}),
            &HashMap::new(),
            &mut NoHooks,
            || {},
        )
        .unwrap();
    let session = Some("session");
    let admit = |ports: &mut HostPorts, binding: &str, name: &str, packet: Value| {
        ports.admit(&inventory, session, session, binding, name, &packet)
    };
    assert_eq!(
        admit(
            &mut ports,
            "other",
            "requests",
            json!({"occurrence": 1, "value": "a"})
        )
        .unwrap_err(),
        "stale host binding"
    );
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "missing",
            json!({"occurrence": 1, "value": "a"})
        )
        .unwrap_err(),
        "unknown host input"
    );
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "requests",
            json!({"occurrence": 1.5, "value": "a"})
        )
        .unwrap_err(),
        "invalid host packet"
    );
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "requests",
            json!({"occurrence": 1, "value": "a", "x": 1})
        )
        .unwrap_err(),
        "invalid host packet"
    );
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "requests",
            json!({"occurrence": 1, "value": 3})
        )
        .unwrap_err(),
        "invalid host input value"
    );
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "requests",
            json!({"occurrence": 2, "value": "a"})
        )
        .unwrap_err(),
        "stale host occurrence"
    );
    let message = admit(
        &mut ports,
        "binding",
        "requests",
        json!({"occurrence": 1, "value": "a"}),
    )
    .unwrap();
    assert_eq!(message["content"], json!({"kind": WIRE, "value": [1, "a"]}));
    assert_eq!(message["to"], port("in"));
    assert_eq!(message["semantic_type_id"], port("in")["type_id"]);
    assert_eq!(
        admit(
            &mut ports,
            "binding",
            "requests",
            json!({"occurrence": 1, "value": "a"})
        )
        .unwrap_err(),
        "stale host occurrence"
    );

    assert_eq!(
        ports.observe(session, "in", &json!({"value": [1, "x"]})),
        Ok(None)
    );
    let event = ports
        .observe(
            session,
            "out",
            &json!({"value": [0, "ignored"], "semantic_value": [1, "done"],
            "semantic_type_id": "sha256:t"}),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        event,
        json!({"kind": "mag.host.outcome", "port": "answers", "packet": {"occurrence": 1, "value": "done"},
            "session_id": "session", "host_binding": "binding", "semantic_type_id": "sha256:t"})
    );
    let failure = ports
        .observe(session, "out", &json!({"value": [2, "early"]}))
        .unwrap_err();
    assert_eq!(
        failure.error,
        "host outcome refers to an unadmitted occurrence"
    );
    assert_eq!(failure.failure, "host-port");
    assert_eq!(failure.from, "out");
}

#[test]
fn admit_refuses_a_dead_input() {
    let actors = json!([host_port("in", "requests", "input")]);
    let mut ports = compile(&actors).unwrap();
    ports.bind(Some("binding")).unwrap();
    let mut inventory = Inventory::new(None);
    inventory
        .apply(
            &json!({"actors": actors}),
            &HashMap::new(),
            &mut NoHooks,
            || {},
        )
        .unwrap();
    inventory
        .apply(
            &json!({"kills": ["in"]}),
            &HashMap::new(),
            &mut NoHooks,
            || {},
        )
        .unwrap();
    assert_eq!(
        ports
            .admit(
                &inventory,
                None,
                None,
                "binding",
                "requests",
                &json!({"occurrence": 1, "value": "a"})
            )
            .unwrap_err(),
        "host input is unavailable"
    );
}
