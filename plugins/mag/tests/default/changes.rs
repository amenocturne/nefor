//! What changes a run from outside: `mag.apply`, and the packets of its host.

use std::slice::from_ref;

use serde_json::{json, Value};

use crate::graph::*;
use crate::graphs::{kinds, mag, of_kind, one_worker, work};
use crate::program::{answer, Mag};

#[test]
fn a_graph_can_change_while_its_run_lives() {
    let mag = mag();
    mag.start("run", &one_worker());
    let firing = work(&mag)[0].clone();
    let added = worker("added");
    let agent = worker("agent");
    let grown = delta(
        from_ref(&added),
        &[route(&agent["outputs"][1], &added["input"], json!([]))],
        &[message(&added["input"], json!("hello"))],
        &[],
    );
    mag.apply("run", &grown).unwrap();
    assert_eq!(work(&mag)[0]["input"], "hello");
    mag.done(&answer(&firing, MID, json!("over the new route")));
    assert_eq!(work(&mag)[0]["input"], "over the new route");

    let events = mag.tell(
        "test",
        &json!({"kind": "mag.apply", "id": "a", "run_id": "run",
        "artifact": delta(&[], &[], &[], &["agent"])}),
    );
    assert_eq!(
        kinds(&events),
        [
            "graph.node.cancel",
            "mag.actor_killed",
            "mag.modification_applied",
            "mag.applied"
        ]
    );
    assert_eq!(events[1]["reason"], "modification");
    assert_eq!(
        json!(events[3]),
        json!({"kind": "mag.applied", "in_reply_to": "a", "ok": true})
    );

    for (id, flavor) in [("agent", "already-dead"), ("nobody", "never-existed")] {
        mag.apply("run", &delta(&[], &[], &[], &[id])).unwrap();
        let events = mag.take_events();
        assert_eq!(kinds(&events), ["mag.modification_noop", "mag.applied"]);
        assert_eq!(
            events[0]["noops"],
            json!([{"op": "kill", "id": id, "flavor": flavor}])
        );
    }
    assert!(!mag.has_ended("run"));
}

#[test]
fn a_change_that_does_not_fit_leaves_the_graph_as_it_was() {
    let mag = mag();
    mag.start("run", &one_worker());
    mag.take_events();
    let refused = |delta: &Value, reason: &str| {
        let error = mag.apply("run", delta).unwrap_err();
        assert!(error.contains(reason), "{reason}: {error}");
        let events = mag.take_events();
        assert!(of_kind(&events, "mag.actor_spawned").is_empty());
        events
    };
    let again = delta(&[worker("agent")], &[], &[], &[]);
    let events = refused(&again, "agent");
    assert_eq!(kinds(&events), ["mag.modification_rejected", "mag.applied"]);
    assert_eq!(events[1]["ok"], false);
    let to_nobody = message(&worker("nobody")["input"], json!("x"));
    refused(&delta(&[], &[], &[to_nobody], &[]), "nobody");
    refused(
        &delta(&[host_port("p", "late", "input")], &[], &[], &[]),
        "host ports",
    );
    let mut with_result = delta(&[], &[], &[], &[]);
    with_result["delta"]["result"] = one_worker()["program"]["initial"]["result"].clone();
    refused(&with_result, "result boundary");
    refused(&one_worker(), "delta");

    let dead = delta(&[], &[], &[], &["agent"]);
    mag.apply("run", &dead).unwrap();
    refused(&again, "agent");
}

#[test]
fn a_change_goes_to_the_only_run_or_the_one_it_names() {
    let mag = mag();
    let nothing = delta(&[], &[], &[], &[]);
    let change = |fields: Value| {
        let mut request = json!({"kind": "mag.apply", "id": "a", "artifact": nothing});
        request
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let events = mag.tell("test", &request);
        let applied = of_kind(&events, "mag.applied")[0];
        applied["ok"].as_bool().unwrap()
    };
    assert!(!change(json!({})), "no run lives");
    mag.start("A", &one_worker());
    assert!(change(json!({})));
    assert!(change(json!({"run_id": "A"})));
    assert!(!change(json!({"run_id": "B"})));
    mag.start("B", &one_worker());
    assert!(!change(json!({})), "two runs live");
    assert!(change(json!({"run_id": "B"})));
}

const WIRE: &str = "nefor.graph.Value";

fn packet() -> Value {
    product(&[int(), string()])
}

fn host_port(id: &str, name: &str, direction: &str) -> Value {
    json!({"id": id, "factory": "nefor.factory.host-port", "type_arguments": [packet()],
        "params": packed(json!({"name": name, "direction": direction})),
        "input": port(id, WIRE, &packet()), "outputs": [port(id, WIRE, &packet())]})
}

/// What comes in as "question" goes out as "answer".
fn echo(more: &[Value], messages: &[Value]) -> Value {
    let ports = [
        host_port("ask", "question", "input"),
        host_port("tell", "answer", "outcome"),
    ];
    let through = route(&ports[0]["outputs"][0], &ports[1]["input"], json!([]));
    let actors = [&[worker("agent")], &ports[..], more].concat();
    program(&actors, &[through], messages)
}

fn bound(mag: &Mag, run: &str, program: &Value) {
    mag.execute("test", run, program, json!({"host_binding": "binding"}))
        .unwrap();
    mag.take_events();
}

#[test]
fn packets_of_the_host_go_in_and_out_by_their_number() {
    let mag = mag();
    bound(&mag, "run", &echo(&[], &[]));
    let good = json!({"kind": "mag.host.input", "id": "in", "run_id": "run", "session_id": "mock-session",
        "host_binding": "binding", "port": "question", "packet": {"occurrence": 1, "value": "hi"}});
    let send = |field: &str, value: Value| {
        let mut input = good.clone();
        input[field] = value;
        mag.tell("host", &input)
    };
    let refused = |field: &str, value: Value, reason: &str| {
        let rejected = json!([{"kind": "mag.host.rejected", "in_reply_to": "in",
            "run_id": if field == "run_id" { value.clone() } else { json!("run") }, "error": reason}]);
        assert_eq!(json!(send(field, value)), rejected);
    };
    refused(
        "run_id",
        json!("another"),
        "unknown run 'another' (not begun, or already ended)",
    );
    refused("session_id", json!("another"), "stale host binding");
    refused("host_binding", json!("another"), "stale host binding");
    refused("port", json!("nowhere"), "unknown host input");
    refused("port", json!("answer"), "unknown host input");
    let packet =
        |occurrence: Value, value: Value| json!({"occurrence": occurrence, "value": value});
    refused("packet", json!({"occurrence": 1}), "invalid host packet");
    refused(
        "packet",
        json!({"occurrence": 1, "value": "hi", "more": 1}),
        "invalid host packet",
    );
    refused(
        "packet",
        packet(json!(1.5), json!("hi")),
        "invalid host packet",
    );
    refused(
        "packet",
        packet(json!(1), json!(7)),
        "invalid host input value",
    );
    refused(
        "packet",
        packet(json!(2), json!("hi")),
        "stale host occurrence",
    );
    let incomplete = send("port", json!(""));
    assert_eq!(kinds(&incomplete), ["mag.error"]);

    let events = mag.tell("host", &good);
    assert_eq!(
        json!(of_kind(&events, "mag.host.outcome")),
        json!([{"kind": "mag.host.outcome", "run_id": "run", "port": "answer",
            "packet": {"occurrence": 1, "value": "hi"}, "session_id": "mock-session",
            "host_binding": "binding", "semantic_type_id": type_id(&self::packet()),
            "semantic_type": self::packet()}])
    );
    refused(
        "packet",
        packet(json!(1), json!("hi")),
        "stale host occurrence",
    );
    let events = send("packet", packet(json!(2), json!("again")));
    assert_eq!(
        of_kind(&events, "mag.host.outcome")[0]["packet"]["occurrence"],
        2
    );
}

#[test]
fn an_outcome_of_a_packet_nobody_sent_fails_the_run() {
    let mag = mag();
    let ahead = message(
        &host_port("tell", "answer", "outcome")["input"],
        json!([9, "ahead"]),
    );
    bound(&mag, "run", &echo(&[], &[ahead]));
    assert_eq!(
        mag.failure("run"),
        "host outcome refers to an unadmitted occurrence"
    );
}

#[test]
fn a_program_with_host_ports_needs_a_host() {
    let mag = mag();
    let with = |program: &Value, fields: Value| mag.execute("test", "run", program, fields);
    let together = "host ports and a non-empty host_binding must be supplied together";
    assert_eq!(with(&echo(&[], &[]), json!({})), Err(together.into()));
    assert_eq!(
        with(&one_worker(), json!({"host_binding": "binding"})),
        Err(together.into())
    );
    let empty = with(&echo(&[], &[]), json!({"host_binding": ""})).unwrap_err();
    assert!(empty.contains("host_binding"));
    let twice = echo(&[host_port("other", "answer", "input")], &[]);
    assert_eq!(
        with(&twice, json!({"host_binding": "b"})),
        Err("duplicate host port name: answer".into())
    );
    let sideways = echo(&[host_port("other", "third", "sideways")], &[]);
    assert_eq!(
        with(&sideways, json!({"host_binding": "b"})),
        Err("invalid host port declaration".into())
    );
}
