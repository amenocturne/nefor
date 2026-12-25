//! What a run does with the graph of its program.

use std::slice::from_ref;

use serde_json::{json, Value};

use crate::graph::*;
use crate::program::{answer, answer_to, Event, Mag};

pub(crate) fn mag() -> Mag {
    Mag::with(&workers(), &[])
}

pub(crate) fn of_kind<'a>(events: &'a [Event], kind: &str) -> Vec<&'a Event> {
    events
        .iter()
        .filter(|event| event["kind"] == kind)
        .collect()
}

pub(crate) fn kinds(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect()
}

/// Starts the program, and gives what the workers were asked for.
pub(crate) fn started(mag: &Mag, program: &Value) -> Vec<Event> {
    mag.start("run", program);
    work(mag)
}

pub(crate) fn work(mag: &Mag) -> Vec<Event> {
    let events = mag.take_events();
    of_kind(&events, "test.work").into_iter().cloned().collect()
}

/// One worker that has been given "go".
pub(crate) fn one_worker() -> Value {
    let agent = worker("agent");
    program(
        from_ref(&agent),
        &[],
        &[message(&agent["input"], json!("go"))],
    )
}

#[test]
fn a_run_says_what_happens_in_order() {
    let mag = mag();
    mag.start("run", &one_worker());
    let mut events = mag.take_events();
    let work = of_kind(&events, "test.work")[0].clone();
    assert_eq!(
        json!(work),
        json!({"kind": "test.work", "run_id": "run", "node_id": "agent", "firing_id": "firing:1",
            "params": {}, "input": "go", "context": {"scope": "r1", "session_id": "mock-session",
                "conversation_id": "mock-session/run", "principal": "untrusted"}})
    );
    mag.done(&answer(&work, OUT, json!("done")));
    events.extend(mag.take_events());
    assert_eq!(
        kinds(&events),
        [
            "mag.run_started",
            "mag.nodes_declared",
            "mag.actor_spawned",
            "mag.modification_applied",
            "mag.arrival",
            "mag.actor_ready",
            "mag.firing",
            "mag.actor_busy",
            "test.work",
            "mag.actor_idle",
            "mag.arrival",
            "mag.run_complete",
            "graph.node.cancel",
            "mag.actor_killed",
            "mag.modification_applied",
            "mag.run_result",
        ]
    );
    let is_observed = |event: &&Event| event.contains_key("observation_seq");
    let observed: Vec<&Event> = events.iter().filter(is_observed).collect();
    assert_eq!(observed.len(), 13);
    for (event, number) in observed.iter().zip(1..) {
        assert_eq!(event["run_id"], "run");
        assert_eq!(event["observation_seq"], number);
        assert!(event["at_ms"].as_u64().unwrap() > 1_700_000_000_000);
    }
    let of = |kind| of_kind(&events, kind)[0];
    assert_eq!(of("mag.run_started")["scope"], "r1");
    assert_eq!(of("mag.run_started")["run_name"], "run");
    assert_eq!(
        of("mag.nodes_declared")["nodes"],
        json!([{"path": ["agent"], "members": ["agent"]}])
    );
    assert_eq!(of("mag.actor_spawned")["id"], "agent");
    assert_eq!(
        of("mag.actor_spawned")["spec"]["factory"],
        "nefor.factory.worker"
    );
    let applied = of_kind(&events, "mag.modification_applied");
    assert_eq!(
        (&applied[0]["spawned"], &applied[0]["killed"]),
        (&json!(["agent"]), &json!({}))
    );
    assert_eq!(
        (&applied[1]["spawned"], &applied[1]["killed"]),
        (&json!({}), &json!(["agent"]))
    );
    assert_eq!(of("mag.firing")["port"], "input");
    assert_eq!(of("mag.firing")["shape"], "single");
    assert_eq!(
        of("mag.firing")["arrivals"],
        json!([{"arrival_id": "initial:1", "wire": IN}])
    );
    assert_eq!(of("graph.node.cancel")["reason"], "retired");
    assert_eq!(of("mag.actor_killed")["reason"], "run_complete");

    let result = json!({"kind": "out", "value": "done", "arrival_id": "arrival:1",
        "semantic_type": string(), "semantic_type_id": type_id(&string()),
        "constructor_id": type_id(&string())});
    assert_eq!(of("mag.run_complete")["from"], "agent");
    assert_eq!(of("mag.run_complete")["result"], result);
    assert_eq!(of("mag.run_result")["in_reply_to"], "run");
    assert_eq!(mag.result("run"), result);
}

#[test]
fn a_firing_is_answered_once() {
    let mag = mag();
    let agent = worker("agent");
    let go = message(&agent["input"], json!("go"));
    let waits_for_other = with_result(
        program(&[agent.clone(), worker("other")], &[], &[go.clone(), go]),
        result(&string(), &[(&worker("other")["outputs"][0], json!([]))]),
    );
    let firings = started(&mag, &waits_for_other);
    assert_eq!(firings.len(), 2);
    let done = answer(&firings[0], OUT, json!("done"));
    for (field, wrong) in [
        ("run_id", "another"),
        ("node_id", "other"),
        ("firing_id", "firing:9"),
    ] {
        let mut stray = done.clone();
        stray.insert(field.into(), json!(wrong));
        assert!(!mag.done(&stray), "{field}");
    }
    assert!(mag.done(&done));
    let events = mag.take_events();
    assert!(
        of_kind(&events, "mag.actor_idle").is_empty(),
        "the other firing is open"
    );
    assert!(!mag.done(&done));
    assert!(mag.done(&answer(&firings[1], OUT, json!("done"))));
    assert_eq!(kinds(&mag.take_events()), ["mag.actor_idle", "mag.arrival"]);
}

#[test]
fn an_error_ends_the_run() {
    let mag = mag();
    let firing = &started(&mag, &one_worker())[0];
    let mut done = answer_to(firing);
    done.insert("error".into(), json!("boom"));
    assert!(mag.done(&done));
    let events = mag.take_events();
    let failed = of_kind(&events, "mag.run_failed")[0];
    assert_eq!(failed["from"], "agent");
    assert_eq!(failed["error"], "boom");
    assert_eq!(failed["failure"], "external-node");
    assert_eq!(
        of_kind(&events, "mag.actor_killed")[0]["reason"],
        "run_failed"
    );
    assert_eq!(mag.failure("run"), "boom");
    assert!(!mag.done(&answer(firing, OUT, json!("late"))));
}

#[test]
fn an_answer_that_is_none_ends_the_run() {
    let good = json!({"wire": OUT, "value": "done"});
    let more = json!({"wire": OUT, "value": "done", "more": 1});
    let answers = [
        json!({}),
        json!({"output": good, "error": "boom"}),
        json!({"output": good, "status": "ok"}),
        json!({"error": ""}),
        json!({"error": {"code": 1}}),
        json!({"output": more}),
        json!({"output": {"wire": OUT}}),
        json!({"output": {"wire": "work.Elsewhere", "value": "done"}}),
        json!({"output": {"wire": OUT, "value": 7}}),
        json!({"output": "done"}),
    ];
    let mag = mag();
    for (number, fields) in answers.into_iter().enumerate() {
        let run = format!("run-{number}");
        mag.start(&run, &one_worker());
        let mut done = answer_to(&work(&mag)[0]);
        done.extend(fields.as_object().unwrap().clone());
        assert!(mag.done(&done));
        assert!(!mag.failure(&run).is_empty(), "{fields}");
        assert!(
            of_kind(&mag.take_events(), "mag.arrival").is_empty(),
            "{fields}"
        );
    }
}

#[test]
fn a_product_waits_for_a_value_in_each_slot() {
    let mag = mag();
    let pair = [string(), string()];
    let both = actor("both", "worker", &product(&pair), &[(OUT, string())]);
    let part = |value: &str, slot, path: Value| {
        message_through(
            &both["input"],
            &string(),
            json!([assemble(&pair, slot, path)]),
            json!(value),
        )
    };
    let parts = [
        part("L1", 0, json!([0])),
        part("L2", 0, json!([0])),
        part("R1", 1, json!([0])),
        part("R2", 1, json!([0])),
        part("other R", 1, json!([1])),
        part("other L", 0, json!([1])),
    ];
    mag.start("run", &program(&[both], &[], &parts));
    let events = mag.take_events();
    let firings = of_kind(&events, "test.work").into_iter();
    let inputs: Vec<_> = firings.map(|firing| firing["input"].clone()).collect();
    assert_eq!(
        inputs,
        [
            json!(["L1", "R1"]),
            json!(["L2", "R2"]),
            json!(["other L", "other R"])
        ]
    );
    assert!(of_kind(&events, "mag.firing")
        .iter()
        .all(|firing| firing["shape"] == "product"));
}

#[test]
fn one_output_can_fill_two_slots() {
    let mag = mag();
    let pair = [string(), string()];
    let agent = worker("agent");
    let both = actor("both", "worker", &product(&pair), &[(OUT, string())]);
    let to_slot = |slot| {
        let steps = json!([assemble(&pair, slot, json!([4]))]);
        route(&agent["outputs"][1], &both["input"], steps)
    };
    let program = program(
        &[agent.clone(), both.clone()],
        &[to_slot(0), to_slot(1)],
        &[message(&agent["input"], json!("go"))],
    );
    let firing = &started(&mag, &program)[0];
    mag.done(&answer(firing, MID, json!("same")));
    assert_eq!(work(&mag)[0]["input"], json!(["same", "same"]));
}

/// Each route takes the output of `agent` its own way, and an alternative that a
/// value is not goes nowhere.
#[test]
fn a_route_takes_its_steps() {
    let mag = mag();
    let unit = primitive("Unit");
    let pair = product(&[string(), int()]);
    let strings = json!({"kind": "list", "item": string()});
    let agent = actor(
        "agent",
        "worker",
        &string(),
        &[(OUT, pair.clone()), (MID, string())],
    );
    let project = |index: usize, ty: &Value| {
        step(
            "Project",
            json!({"input": pair, "output": ty, "index": index}),
        )
    };
    let pack_left = alternative("Pack", "Left", &string());
    let empty = step("EmptyList", string());
    let ways = [
        ("whole", pair.clone(), json!([]), Some(json!(["x", 7]))),
        (
            "first",
            string(),
            json!([project(0, &string())]),
            Some(json!("x")),
        ),
        ("second", int(), json!([project(1, &int())]), Some(json!(7))),
        (
            "packed",
            either(),
            json!([project(0, &string()), pack_left]),
            Some(json!({"constructor": "Left", "value": "x"})),
        ),
        (
            "unpacked",
            string(),
            json!([
                project(0, &string()),
                pack_left,
                alternative("Unpack", "Left", &string())
            ]),
            Some(json!("x")),
        ),
        (
            "stopped",
            int(),
            json!([
                project(0, &string()),
                pack_left,
                alternative("Unpack", "Right", &int())
            ]),
            None,
        ),
        (
            "unit",
            unit.clone(),
            json!([step("Unit", pair.clone())]),
            Some(json!(null)),
        ),
        (
            "empty",
            strings,
            json!([step("Unit", pair.clone()), empty]),
            Some(json!([])),
        ),
    ];
    let mut actors = vec![agent.clone()];
    let mut routes = Vec::new();
    for (name, ty, steps, _) in &ways {
        let way = actor(name, "worker", ty, &[(OUT, string())]);
        routes.push(route(&agent["outputs"][0], &way["input"], steps.clone()));
        actors.push(way);
    }
    let program = with_result(
        program(&actors, &routes, &[message(&agent["input"], json!("go"))]),
        result(&string(), &[(&agent["outputs"][1], json!([]))]),
    );
    let firing = &started(&mag, &program)[0];
    mag.done(&answer(firing, OUT, json!(["x", 7])));
    let events = mag.take_events();
    assert_eq!(
        of_kind(&events, "mag.arrival").len(),
        1,
        "one value, whatever its routes"
    );
    let work = of_kind(&events, "test.work").into_iter();
    let got: Vec<_> = work
        .map(|w| (w["node_id"].as_str().unwrap(), w["input"].clone()))
        .collect();
    let expected = ways
        .iter()
        .filter_map(|(name, _, _, value)| Some((*name, value.clone()?)));
    assert_eq!(got, expected.collect::<Vec<_>>());
}

#[test]
fn a_value_of_an_adt_names_its_constructor() {
    let mag = mag();
    let agent = actor("agent", "worker", &string(), &[(OUT, either())]);
    let program = program(
        from_ref(&agent),
        &[],
        &[message(&agent["input"], json!("go"))],
    );
    let concrete = mag::json::concrete_type_from_json(&either()).unwrap();
    for (run, constructor, value) in [("left", "Left", json!("x")), ("right", "Right", json!(7))] {
        mag.start(run, &program);
        let value = json!({"constructor": constructor, "value": value});
        mag.done(&answer(&work(&mag)[0], OUT, value.clone()));
        let result = mag.result(run);
        assert_eq!(result["value"], value);
        let id = concrete.constructor_id(constructor).unwrap();
        assert_eq!(result["constructor_id"], id.as_str());
    }
    for wrong in [
        json!("x"),
        json!({"constructor": "Up", "value": "x"}),
        json!({"constructor": "Left", "value": 7}),
    ] {
        let run = wrong.to_string();
        mag.start(&run, &program);
        mag.done(&answer(&work(&mag)[0], OUT, wrong));
        assert!(mag.failure(&run).contains("agent"));
    }
}

#[test]
fn a_result_that_is_no_output_as_it_is_comes_from_the_run() {
    let mag = mag();
    let agent = worker("agent");
    let output = &agent["outputs"][0];
    let packed = json!([alternative("Pack", "Left", &string())]);
    let program = with_result(one_worker(), result(&either(), &[(output, packed)]));
    let firing = &started(&mag, &program)[0];
    mag.done(&answer(firing, OUT, json!("done")));
    let events = mag.take_events();
    let arrivals = of_kind(&events, "mag.arrival");
    let origins: Vec<_> = arrivals.iter().map(|arrival| &arrival["from"]).collect();
    assert_eq!(origins, ["agent", "mag.result"]);
    assert_eq!(
        of_kind(&events, "mag.run_complete")[0]["from"],
        "mag.result"
    );
    let result = mag.result("run");
    assert_eq!(
        result["value"],
        json!({"constructor": "Left", "value": "done"})
    );
    assert_eq!(result["arrival_id"], arrivals[1]["arrival_id"]);
}

#[test]
fn the_first_value_that_gets_to_the_result_is_it() {
    let mag = mag();
    let agent = worker("agent");
    let output = &agent["outputs"][0];
    let twice = result(&string(), &[(output, json!([])), (output, json!([]))]);
    let firing = &started(&mag, &with_result(one_worker(), twice))[0];
    mag.done(&answer(firing, OUT, json!("done")));
    let events = mag.take_events();
    let ignored = of_kind(&events, "mag.terminal_settlement_ignored")[0];
    assert_eq!(ignored["from"], "agent");
    assert_eq!(ignored["accepted_from"], "agent");
    assert_eq!(ignored["reason"], "already_settled");
    assert_eq!(of_kind(&events, "mag.run_complete").len(), 1);
    assert_eq!(mag.result("run")["value"], "done");
}

#[test]
fn a_result_no_actor_has_a_part_in_is_there_at_once() {
    let mag = mag();
    let strings = json!({"kind": "list", "item": string()});
    let mut nothing = result(&strings, &[]);
    let steps = json!([step("Unit", primitive("Unit")), step("EmptyList", string())]);
    nothing["from"]["through"] = json!([{"steps": steps}]);
    mag.start("run", &with_result(one_worker(), nothing));
    let events = mag.take_events();
    assert_eq!(
        of_kind(&events, "mag.run_complete")[0]["from"],
        "mag.result"
    );
    assert_eq!(mag.result("run")["value"], json!([]));
}

/// An actor that has done its work says so, for those that only wait for that.
#[test]
fn a_node_that_has_answered_says_unit() {
    let mag = mag();
    let unit = primitive("Unit");
    let agent = actor(
        "agent",
        "worker",
        &string(),
        &[(OUT, string()), ("mag.Unit", unit.clone())],
    );
    let next = actor("next", "worker", &unit, &[(OUT, string())]);
    let program = with_result(
        program(
            &[agent.clone(), next.clone()],
            &[route(&agent["outputs"][1], &next["input"], json!([]))],
            &[message(&agent["input"], json!("go"))],
        ),
        result(&string(), &[(&next["outputs"][0], json!([]))]),
    );
    let firing = &started(&mag, &program)[0];
    mag.done(&answer(firing, OUT, json!("done")));
    let next = &work(&mag)[0];
    assert_eq!(next["node_id"], "next");
    assert_eq!(next["input"], json!(null));
    mag.done(&answer(next, OUT, json!("end")));
    assert_eq!(mag.result("run")["value"], "end");
}

#[test]
fn a_source_says_its_constant_and_goes_on_to_others() {
    let mag = mag();
    let agent = worker("agent");
    let stored = json!({"type": type_id(&string()), "value": "typed"});
    let sources = [
        source("bare", json!("as written")),
        source("stored", stored),
    ];
    let to_agent = |source: &Value| route(&source["outputs"][0], &agent["input"], json!([]));
    let starts = [
        message(&sources[0]["input"], json!(null)),
        message(&sources[1]["input"], json!(null)),
    ];
    let routes = [to_agent(&sources[0]), to_agent(&sources[1])];
    let [bare, stored] = sources;
    let firings = started(
        &mag,
        &program(&[agent.clone(), bare, stored], &routes, &starts),
    );
    let inputs: Vec<_> = firings.iter().map(|firing| &firing["input"]).collect();
    assert_eq!(inputs, ["as written", "typed"]);
}

#[test]
fn runs_keep_to_themselves() {
    let mag = mag();
    let mut firings = Vec::new();
    for run in ["A", "B", "C"] {
        mag.start(run, &one_worker());
        let events = mag.take_events();
        assert_eq!(of_kind(&events, "mag.run_started")[0]["observation_seq"], 1);
        firings.push(of_kind(&events, "test.work")[0].clone());
    }
    let scopes: Vec<_> = firings
        .iter()
        .map(|firing| &firing["context"]["scope"])
        .collect();
    assert_eq!(scopes, ["r1", "r2", "r3"]);
    assert_eq!(
        mag.execute("test", "A", &one_worker(), json!({})),
        Err("run 'A' is already live".into())
    );
    mag.done(&answer(&firings[1], OUT, json!("of B")));
    assert_eq!(mag.result("B")["value"], "of B");
    mag.kill("A");
    let events = mag.take_events();
    assert_eq!(events.last().unwrap()["status"], "killed");
    let killed = of_kind(&events, "mag.actor_killed");
    let killed = killed.last().unwrap();
    assert_eq!(
        (&killed["run_id"], &killed["reason"]),
        (&json!("A"), &json!("killed"))
    );
    assert!(!mag.done(&answer(&firings[0], OUT, json!("late"))));
    mag.done(&answer(&firings[2], OUT, json!("of C")));
    assert_eq!(mag.result("C")["value"], "of C");
    mag.start("A", &one_worker());
}

#[test]
fn an_interrupted_node_still_answers() {
    let mag = mag();
    let agent = worker("agent");
    let idle = worker("idle");
    let program = program(
        &[agent.clone(), idle],
        &[],
        &[message(&agent["input"], json!("go"))],
    );
    let firing = &started(&mag, &program)[0];
    let interrupt = json!({"kind": "mag.interrupt_run", "run_id": "run"});
    let events = mag.tell("test", &interrupt);
    assert_eq!(
        kinds(&events),
        [
            "graph.node.cancel",
            "graph.node.cancel",
            "mag.run_interrupted"
        ]
    );
    for (cancel, node) in events.iter().zip(["agent", "idle"]) {
        assert_eq!(cancel["node_id"], node);
        assert_eq!(cancel["reason"], "interrupt");
    }
    mag.done(&answer(firing, OUT, json!("what there was")));
    assert_eq!(mag.result("run")["value"], "what there was");

    let events = mag.take_events();
    let retired = of_kind(&events, "graph.node.cancel");
    let retired: Vec<_> = retired
        .iter()
        .map(|cancel| (&cancel["node_id"], &cancel["reason"]))
        .collect();
    assert_eq!(
        retired,
        [
            (&json!("agent"), &json!("retired")),
            (&json!("idle"), &json!("retired"))
        ]
    );
    assert!(mag.tell("test", &interrupt).is_empty());
}

#[test]
fn a_terminated_run_fails_at_once() {
    let mag = mag();
    mag.start("run", &one_worker());
    let terminate = json!({"kind": "mag.interrupt_run", "run_id": "run", "terminate": true});
    mag.step("test", &terminate);
    assert_eq!(mag.failure("run"), "interrupted by user");
    let events = mag.take_events();
    assert_eq!(
        of_kind(&events, "mag.actor_killed")[0]["reason"],
        "run_failed"
    );
}

#[test]
fn every_run_can_be_killed_at_once() {
    let mag = mag();
    mag.start("A", &one_worker());
    mag.start("B", &one_worker());
    let events = mag.tell("test", &json!({"kind": "mag.kill_all_runs"}));
    let results: Vec<_> = of_kind(&events, "mag.run_result")
        .iter()
        .map(|result| (result["run_id"].clone(), result["status"].clone()))
        .collect();
    assert_eq!(
        results,
        [(json!("A"), json!("killed")), (json!("B"), json!("killed"))]
    );
}

#[test]
fn a_node_gets_the_signals_it_takes() {
    let mag = mag();
    mag.start("run", &one_worker());
    let signal = |node: &str, name: &str| {
        mag.tell(
            "test",
            &json!({"kind": "mag.signal_node", "run_id": "run", "node_id": node,
            "name": name, "message": 42}),
        )
    };
    assert_eq!(
        json!(signal("agent", "update")),
        json!([{"kind": "graph.node.signal", "run_id": "run", "node_id": "agent",
            "name": "update", "message": 42}])
    );
    assert!(signal("agent", "unknown").is_empty());
    assert!(signal("nobody", "update").is_empty());
}

#[test]
fn a_deferred_reply_is_input_for_its_node() {
    let mag = mag();
    let agent = worker("agent");
    let waiting = program(&[agent], &[], &[]);
    mag.start("run", &waiting);
    mag.take_events();
    let reply = |run: &str, node: &str, value: Value| json!({"run_id": run, "node_id": node, "id": "reply", "value": value});
    for stray in [
        reply("another", "agent", json!("late")),
        reply("run", "nobody", json!("late")),
        reply("run", "agent", json!(7)),
    ] {
        assert!(!mag.deferred_reply(&stray));
        assert_eq!(
            json!(mag.take_events()),
            json!([{"kind": "mag.deferred_reply_received", "accepted": false, "id": "reply"}])
        );
    }
    assert!(mag.deferred_reply(&reply("run", "agent", json!("late"))));
    let firing = &work(&mag)[0];
    assert_eq!(firing["input"], "late");
    mag.done(&answer(firing, OUT, json!("done")));
    assert_eq!(mag.result("run")["value"], "done");
}

#[test]
fn a_node_can_be_resumed_without_an_arrival() {
    let mag = mag();
    mag.start("run", &one_worker());
    mag.take_events();
    let resume = |run: &str, actor: &str| {
        mag.tell(
            "test",
            &json!({"kind": "mag.resume_actor", "id": "r", "run_id": run,
            "actor_id": actor, "message": {"cause": "person"}}),
        )
    };
    let events = resume("run", "agent");
    let firing = of_kind(&events, "mag.firing")[0];
    assert_eq!(firing["arrivals"], json!({}));
    assert!(!firing.contains_key("port") && !firing.contains_key("shape"));
    assert_eq!(
        of_kind(&events, "test.work")[0]["input"],
        json!({"cause": "person"})
    );
    for (run, actor) in [("run", "nobody"), ("another", "agent")] {
        assert_eq!(
            json!(resume(run, actor)),
            json!([{"kind": "mag.actor_resumed", "in_reply_to": "r",
            "run_id": run, "actor_id": actor, "accepted": false}])
        );
    }
}
