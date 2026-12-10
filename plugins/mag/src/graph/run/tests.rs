//! Routing cases ported from `tests/lua/mag-kernel/routing_test.lua`,
//! `activity_test.lua` and `lazy_construct_test.lua`, and the routing half of
//! `tests/topology_lua.rs` "kernel status outputs". A fake work host stands in
//! for work.lua: each factory's behavior answers a firing with its `done`s.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::*;
use crate::graph::firing::ActivationMessage;
use crate::graph::semantic;
use crate::graph::topology::ActorPorts;

#[derive(Default)]
struct Shared {
    events: Vec<Value>,
    info: Vec<String>,
    error: Vec<String>,
    /// `open:<id>`, `fire:<id>`, `kill:<id>` in call order.
    calls: Vec<String>,
    /// `<token>:<reason>` for each tool batch routing dropped.
    dropped: Vec<String>,
    now: i64,
}

type State = Rc<RefCell<Shared>>;
type Behavior = Box<dyn FnMut(&str, &str, &Fire) -> Vec<Done>>;

#[derive(Default)]
struct FakeHost {
    state: State,
    behaviors: HashMap<String, Behavior>,
    factories: HashMap<String, String>,
}

impl WorkHost for FakeHost {
    fn open(&mut self, record: &ActorRecord, _answers: &mut Vec<Done>) -> Result<(), String> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("open:{}", record.id));
        self.factories
            .insert(record.id.clone(), record.factory.clone());
        Ok(())
    }

    fn fire(&mut self, id: &str, firing_id: &str, fire: &Fire, answers: &mut Vec<Done>) {
        self.state.borrow_mut().calls.push(format!("fire:{id}"));
        let factory = self.factories.get(id).cloned().unwrap_or_default();
        if let Some(behavior) = self.behaviors.get_mut(&factory) {
            answers.extend(behavior(id, firing_id, fire));
        }
    }

    fn resume(&mut self, id: &str, _firing_id: &str, _message: &Value, _answers: &mut Vec<Done>) {
        self.state.borrow_mut().calls.push(format!("resume:{id}"));
    }

    fn kill(&mut self, id: &str) {
        self.state.borrow_mut().calls.push(format!("kill:{id}"));
    }
}

/// Records the spawn and kill events the run's observer publishes.
struct Observer(State);

impl InventoryHooks for Observer {
    fn log(&mut self, level: LogLevel, message: &str) {
        if level == LogLevel::Error {
            self.0.borrow_mut().error.push(message.to_owned());
        }
    }
    fn spawned(&mut self, record: &ActorRecord) {
        self.0
            .borrow_mut()
            .events
            .push(json!({"kind": "mag.actor_spawned", "id": record.id}));
    }
    fn killed(&mut self, id: &str) {
        self.0
            .borrow_mut()
            .events
            .push(json!({"kind": "mag.actor_killed", "id": id}));
    }
}

struct Harness {
    run: Run<'static, FakeHost>,
    state: State,
    actors: HashMap<String, Value>,
}

fn approval() -> Value {
    json!({"noun": "test node", "permission": {"kind": "noop"},
        "judge": {"kind": "noop"}, "cancel": {"kind": "noop"}})
}

fn declaration(name: &str, inputs: Value, outputs: &[&str]) -> Value {
    json!({"name": name, "params": {}, "inputs": inputs, "outputs": outputs,
        "approval": approval()})
}

fn harness(declarations: Vec<Value>) -> Harness {
    let mut registry = Registry::new();
    for declaration in declarations {
        registry.register(declaration).unwrap();
    }
    let registry: &'static Registry = Box::leak(Box::new(registry));
    let state = State::default();
    let hooks = RunHooks {
        events: {
            let state = state.clone();
            Box::new(move |event| state.borrow_mut().events.push(event.to_json()))
        },
        log: {
            let state = state.clone();
            Box::new(move |level, message| {
                let mut state = state.borrow_mut();
                match level {
                    LogLevel::Info => state.info.push(message.to_owned()),
                    LogLevel::Error => state.error.push(message.to_owned()),
                    LogLevel::Warn => {}
                }
            })
        },
        now_ms: {
            let state = state.clone();
            Box::new(move || state.borrow().now)
        },
        dropped: {
            let state = state.clone();
            Box::new(move |Dropped::ToolBatch(token, reason)| {
                state
                    .borrow_mut()
                    .dropped
                    .push(format!("{}:{reason}", token.0));
            })
        },
        ..RunHooks::default()
    };
    let host = FakeHost {
        state: state.clone(),
        ..FakeHost::default()
    };
    Harness {
        run: Run::new(Inventory::new(None), registry, host, hooks),
        state,
        actors: HashMap::new(),
    }
}

impl Harness {
    fn behave(
        &mut self,
        factory: &str,
        behavior: impl FnMut(&str, &str, &Fire) -> Vec<Done> + 'static,
    ) {
        self.run
            .host_mut()
            .behaviors
            .insert(factory.to_owned(), Box::new(behavior));
    }

    fn advance(&self, ms: i64) {
        self.state.borrow_mut().now += ms;
    }

    /// Topology preflight and install, then the actor fold, then the
    /// initial messages: the order the kernel applies a modification in.
    fn apply(&mut self, modification: Value) -> Result<(), String> {
        let existing: Vec<ActorPorts> = self
            .run
            .inventory()
            .records()
            .filter_map(|record| {
                ActorPorts::from_json(&json!({"id": record.id, "input": record.input,
                    "outputs": record.outputs}))
            })
            .collect();
        let state = self
            .run
            .topology()
            .preflight(&modification, &existing)
            .map_err(|error| error.to_string())?;
        let snapshot = self.run.topology().snapshot();
        self.run.topology_mut().install(&state);
        let actors = modification.get("actors").cloned().unwrap_or(json!([]));
        let kills = modification.get("kills").cloned().unwrap_or(json!([]));
        let mut observer = Observer(self.state.clone());
        if let Err(error) = self.run.apply_actors(
            &json!({"actors": actors, "kills": kills}),
            &HashMap::new(),
            &mut observer,
            || {},
        ) {
            self.run.topology_mut().restore(snapshot);
            return Err(error.to_string());
        }
        for actor in actors.as_array().into_iter().flatten() {
            let id = actor["id"].as_str().unwrap_or_default().to_owned();
            self.actors.insert(id, actor.clone());
        }
        for message in &state.messages {
            self.run
                .initial(message)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Spawns `id` from its factory's first input and declared outputs plus
    /// the wires it routes, routing each wire to the listed destinations.
    fn spawn(&mut self, id: &str, factory: &str, routes: &[(&str, &str)]) -> Value {
        let declaration = self
            .run
            .routing
            .registry
            .declaration(factory)
            .unwrap()
            .clone();
        let (input_wire, input_type) = match declaration["inputs"]
            .as_object()
            .and_then(|inputs| inputs.values().next())
        {
            Some(Value::String(wire)) => (wire.clone(), descriptor(wire)),
            Some(shape) => {
                let parts: Vec<&str> = shape["product"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|part| part.as_str().unwrap())
                    .collect();
                let items: Vec<Value> = parts.iter().map(|wire| descriptor(wire)).collect();
                (
                    parts[0].to_owned(),
                    json!({"kind": "product", "items": items}),
                )
            }
            None => ("mag.Unit".to_owned(), descriptor("mag.Unit")),
        };
        let mut wires: Vec<String> = declaration["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|wire| wire.as_str().unwrap().to_owned())
            .collect();
        for (wire, _) in routes {
            if !wires.iter().any(|existing| existing == wire) {
                wires.push((*wire).to_owned());
            }
        }
        let outputs: Vec<Value> = wires
            .iter()
            .map(|wire| port(id, wire, &descriptor(wire)))
            .collect();
        let actor = json!({"id": id, "factory": factory, "type_arguments": [], "params": {},
            "input": port(id, &input_wire, &input_type), "outputs": outputs});
        let mut typed_routes = Vec::new();
        for (wire, destination) in routes {
            let target = self.actors[*destination]["input"].clone();
            let source = outputs
                .iter()
                .find(|output| output["wire"] == *wire)
                .unwrap()
                .clone();
            let slot = self
                .run
                .topology()
                .routes()
                .iter()
                .filter(|route| route.to.actor == *destination)
                .count();
            let mut transforms = json!([]);
            if target["type"]["kind"] == "product" {
                transforms = json!([{"constructor": "Assemble", "value": {
                    "inputs": target["type"]["items"], "output": target["type"],
                    "slot": slot, "path": [0], "kind": "product"}}]);
            }
            typed_routes.push(json!({"id": format!("{id}:{wire}:{destination}:{slot}"),
                "from": source, "to": target, "transforms": transforms}));
        }
        self.apply(json!({"actors": [actor.clone()], "routes": typed_routes}))
            .unwrap();
        actor
    }

    /// Delivers a whole value to `id`'s input, as a graph input would.
    fn deliver(&mut self, id: &str, from: &str, message: Value) {
        let input = self.actors[id]["input"].clone();
        let (arrival_id, _) = self.run.next_arrival_id();
        let arrival = TypedArrival::initial(ArrivalFields {
            arrival_id,
            from: Some(from.to_owned()),
            type_id: input["type_id"].as_str().unwrap().to_owned(),
            r#type: input["type"].clone(),
            constructor_id: input["type_id"].as_str().map(str::to_owned),
            protocol_wire: input["wire"].as_str().unwrap().to_owned(),
            product_position: Some(-1),
            payload: message,
            ..ArrivalFields::default()
        });
        self.run.deliver(id, arrival).unwrap();
    }

    fn events(&self) -> Vec<Value> {
        self.state.borrow().events.clone()
    }

    /// The lifecycle events of one actor, firings left out.
    fn events_for(&self, id: &str) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|event| event["id"] == id && event["kind"] != "mag.firing")
            .collect()
    }

    fn kinds_for(&self, id: &str) -> Vec<String> {
        self.events_for(id)
            .iter()
            .map(|event| event["kind"].as_str().unwrap().to_owned())
            .collect()
    }

    fn opened(&self, id: &str) -> usize {
        let call = format!("open:{id}");
        self.state
            .borrow()
            .calls
            .iter()
            .filter(|c| **c == call)
            .count()
    }

    fn run_failures(&self) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|event| event["kind"] == "mag.run_failed")
            .collect()
    }
}

fn json_value() -> Value {
    json!({"kind": "primitive", "name": "JsonValue"})
}

fn string_type() -> Value {
    json!({"kind": "primitive", "name": "String"})
}

/// `mag.Unit` is the Unit primitive; any other wire a nominal type whose
/// body accepts any value.
fn descriptor(wire: &str) -> Value {
    if wire == "mag.Unit" {
        return json!({"kind": "primitive", "name": "Unit"});
    }
    json!({"kind": "named", "name": wire, "arguments": [], "body": json_value()})
}

fn port(id: &str, wire: &str, ty: &Value) -> Value {
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": id}},
        "wire": wire, "type": ty, "type_id": semantic::id(ty).unwrap()})
}

fn actor(id: &str, factory: &str, input: Option<&Value>, outputs: &[&Value]) -> Value {
    let mut actor = json!({"id": id, "factory": factory, "type_arguments": [], "params": {},
        "outputs": outputs});
    if let Some(input) = input {
        actor["input"] = input.clone();
    }
    actor
}

fn initial(to: &Value, content: Value) -> Value {
    json!({"to": to, "semantic_type": to["type"], "semantic_type_id": to["type_id"],
        "transforms": [], "content": content})
}

fn typed_initial(to: &Value, value: &str) -> Value {
    initial(
        to,
        json!({"kind": to["wire"], "value": value, "semantic_value": value}),
    )
}

fn ok(firing_id: &str) -> Vec<Done> {
    vec![Done {
        firing_id: Some(firing_id.to_owned()),
        status: Status::Ok,
        outputs: Vec::new(),
    }]
}

fn emit(firing_id: &str, outputs: Vec<Value>) -> Vec<Done> {
    vec![Done {
        firing_id: Some(firing_id.to_owned()),
        status: Status::Ok,
        outputs: outputs.into_iter().map(Output::new).collect(),
    }]
}

fn failed(firing_id: &str, failure: &str, value: Option<Value>) -> Vec<Done> {
    vec![Done {
        firing_id: Some(firing_id.to_owned()),
        status: Status::Failed {
            failure: Some(failure.to_owned()),
            value,
        },
        outputs: Vec::new(),
    }]
}

/// A later answer to `firing_id`, from outside the call that fired it.
fn settle(firing_id: &str, status: Status, outputs: Vec<Value>) -> Done {
    Done {
        firing_id: Some(firing_id.to_owned()),
        status,
        outputs: outputs.into_iter().map(Output::new).collect(),
    }
}

/// The id of the last firing `id` was handed.
fn firing_of(h: &Harness, id: &str) -> String {
    h.events()
        .iter()
        .rev()
        .find(|event| event["kind"] == "mag.firing" && event["id"] == id)
        .and_then(|event| event["firing_id"].as_str())
        .unwrap()
        .to_owned()
}

type Received = Rc<RefCell<Vec<ActivationMessage>>>;

fn recording(received: &Received) -> impl FnMut(&str, &str, &Fire) -> Vec<Done> + 'static {
    let received = received.clone();
    move |_, firing_id, fire| {
        received
            .borrow_mut()
            .push(fire.activation.messages[0].clone());
        ok(firing_id)
    }
}

// ---- routing_test.lua -----------------------------------------------------

#[test]
fn two_stub_actors_exchange_a_message_by_id() {
    let mut h = harness(vec![
        declaration("producer", json!({"input": "start.Kick"}), &["hop.Ping"]),
        declaration("consumer", json!({"input": "hop.Ping"}), &[]),
    ]);
    let got = Received::default();
    h.behave("consumer", recording(&got));
    h.behave("producer", |_, firing_id, _| {
        emit(
            firing_id,
            vec![json!({"kind": "hop.Ping", "from": "a", "payload": "hello-from-a"})],
        )
    });
    h.spawn("b", "consumer", &[]);
    h.spawn("a", "producer", &[("hop.Ping", "b")]);

    h.deliver("a", "seed", json!({"kind": "start.Kick", "task": "go"}));

    let got = got.borrow();
    assert_eq!(got.len(), 1, "b received exactly one routed message");
    assert_eq!(
        got[0].from.as_deref(),
        Some("a"),
        "signed with the sender id"
    );
    assert_eq!(got[0].tag, "hop.Ping", "carries the routed output type");
    assert_eq!(got[0].message["payload"], "hello-from-a", "payload intact");
}

#[test]
fn first_delivery_opens_the_node_and_later_deliveries_reuse_it() {
    let mut h = harness(vec![declaration("sink", json!({"input": "q.Item"}), &[])]);
    let order = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let order = order.clone();
        h.behave("sink", move |_, firing_id, fire| {
            order.borrow_mut().push(format!(
                "deliver:{}",
                fire.activation.messages[0].message["n"]
            ));
            ok(firing_id)
        });
    }
    let answer = descriptor("test.Answer");
    h.apply(
        json!({"actors": [actor("b", "sink", Some(&port("b", "q.Item", &answer)),
        &[&port("b", "mag.Unit", &descriptor("mag.Unit"))])]}),
    )
    .unwrap();

    assert!(
        h.state.borrow().calls.is_empty(),
        "registration alone opens nothing"
    );
    h.deliver("b", "a", json!({"kind": "q.Item", "n": 1}));
    assert_eq!(
        h.state.borrow().calls,
        ["open:b", "fire:b"],
        "open, then the first activation"
    );
    assert_eq!(*order.borrow(), ["deliver:1"]);

    h.deliver("b", "a", json!({"kind": "q.Item", "n": 2}));
    assert_eq!(
        h.state.borrow().calls,
        ["open:b", "fire:b", "fire:b"],
        "no reopen"
    );
    assert_eq!(*order.borrow(), ["deliver:1", "deliver:2"]);

    let readied = h
        .events()
        .iter()
        .filter(|event| event["kind"] == "mag.actor_ready" && event["id"] == "b")
        .count();
    assert_eq!(readied, 1, "opening surfaced exactly one mag.actor_ready");
}

#[test]
fn a_send_to_a_dead_target_drops_with_a_log_entry() {
    let mut h = harness(vec![
        declaration("producer", json!({"input": "start.Kick"}), &["hop.Ping"]),
        declaration("consumer", json!({"input": "hop.Ping"}), &[]),
    ]);
    h.behave("consumer", |_, firing_id, _| ok(firing_id));
    h.behave("producer", |_, firing_id, _| {
        emit(
            firing_id,
            vec![json!({"kind": "hop.Ping", "from": "a", "payload": "x"})],
        )
    });
    h.spawn("b", "consumer", &[]);
    h.spawn("a", "producer", &[("hop.Ping", "b")]);

    h.apply(json!({"kills": ["b"]})).unwrap();
    h.deliver("a", "seed", json!({"kind": "start.Kick"}));

    let dropped = h
        .state
        .borrow()
        .info
        .iter()
        .any(|m| m.contains("send dropped") && m.contains("'b'"));
    assert!(dropped, "routing a message to a dead target logs a drop");
    assert_eq!(h.opened("b"), 0);
}

#[test]
fn a_duplicate_or_late_done_routes_nothing() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "job.Start"}), &["job.Done"]),
        declaration("sink", json!({"input": "job.Done"}), &[]),
        declaration("dep", json!({"input": "mag.Unit"}), &[]),
    ]);
    let got = Received::default();
    let units = Received::default();
    h.behave("sink", recording(&got));
    h.behave("dep", recording(&units));
    let firings = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let firings = firings.clone();
        h.behave("worker", move |_, firing_id, _| {
            firings.borrow_mut().push(firing_id.to_owned());
            Vec::new()
        });
    }
    h.spawn("out", "sink", &[]);
    h.spawn("d", "dep", &[]);
    h.spawn("w", "worker", &[("job.Done", "out"), ("mag.Unit", "d")]);
    let answer = |firing_id: &str, token: u64| {
        let mut output = Output::new(json!({"kind": "job.Done", "from": "w"}));
        output.discard_tool_batch = Some(DiscardToken(token));
        Done {
            firing_id: Some(firing_id.to_owned()),
            status: Status::Ok,
            outputs: vec![output],
        }
    };
    let ignored = |h: &Harness| -> Vec<Value> {
        h.events()
            .into_iter()
            .filter(|event| event["kind"] == "mag.emission_ignored")
            .collect()
    };

    h.deliver("w", "seed", json!({"kind": "job.Start"}));
    let first = firings.borrow()[0].clone();
    h.run.on_done("w", answer(&first, 1)).unwrap();
    assert_eq!((got.borrow().len(), units.borrow().len()), (1, 1));

    // The same done again: its firing closed with the first.
    h.run.on_done("w", answer(&first, 2)).unwrap();
    assert_eq!(
        (got.borrow().len(), units.borrow().len()),
        (1, 1),
        "a duplicate done routes neither its output nor mag.Unit"
    );
    assert_eq!(
        ignored(&h),
        [
            json!({"kind": "mag.emission_ignored", "from": "w", "message_kind": "job.Done",
            "reason": "no_open_firing"})
        ]
    );
    assert_eq!(h.state.borrow().dropped, ["2:no_open_firing"]);

    // A second firing closes on a bare status; outputs tagged with it later
    // are late.
    h.deliver("w", "seed", json!({"kind": "job.Start"}));
    let second = firings.borrow()[1].clone();
    h.run.on_done("w", ok(&second).remove(0)).unwrap();
    assert_eq!((got.borrow().len(), units.borrow().len()), (1, 2));
    assert_eq!(h.kinds_for("w").last().unwrap(), "mag.actor_idle");
    h.run.on_done("w", answer(&second, 3)).unwrap();
    assert_eq!(
        (got.borrow().len(), units.borrow().len()),
        (1, 2),
        "a late done routes neither its output nor mag.Unit"
    );
    assert_eq!(ignored(&h).len(), 2);
    assert_eq!(
        h.state.borrow().dropped,
        ["2:no_open_firing", "3:no_open_firing"]
    );
    assert_eq!(
        h.kinds_for("w").last().unwrap(),
        "mag.actor_idle",
        "a late done opens no activity"
    );
}

#[test]
fn a_done_outside_any_firing_routes_nothing() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "job.Start"}), &["job.Done"]),
        declaration("sink", json!({"input": "job.Done"}), &[]),
        declaration("dep", json!({"input": "mag.Unit"}), &[]),
    ]);
    let got = Received::default();
    let units = Received::default();
    h.behave("sink", recording(&got));
    h.behave("dep", recording(&units));
    h.behave("worker", |_, _, _| Vec::new());
    h.spawn("out", "sink", &[]);
    h.spawn("d", "dep", &[]);
    h.spawn("w", "worker", &[("job.Done", "out"), ("mag.Unit", "d")]);
    h.deliver("w", "seed", json!({"kind": "job.Start"}));
    let mut output = Output::new(json!({"kind": "job.Done", "from": "w"}));
    output.discard_tool_batch = Some(DiscardToken(4));

    h.run
        .on_done(
            "w",
            Done {
                firing_id: None,
                status: Status::Ok,
                outputs: vec![output],
            },
        )
        .unwrap();
    assert_eq!(
        (got.borrow().len(), units.borrow().len()),
        (0, 0),
        "no output and no mag.Unit without the firing it answers"
    );
    let ignored: Vec<Value> = h
        .events()
        .into_iter()
        .filter(|event| event["kind"] == "mag.emission_ignored")
        .collect();
    assert_eq!(
        ignored,
        [
            json!({"kind": "mag.emission_ignored", "from": "w", "message_kind": "job.Done",
            "reason": "no_firing"})
        ]
    );
    assert_eq!(h.state.borrow().dropped, ["4:no_firing"]);
    assert_eq!(
        h.kinds_for("w").last().unwrap(),
        "mag.actor_busy",
        "the open firing stays open: nothing closed it"
    );

    let firing = firing_of(&h, "w");
    h.run
        .on_done(
            "w",
            settle(
                &firing,
                Status::Ok,
                vec![json!({"kind": "job.Done", "from": "w"})],
            ),
        )
        .unwrap();
    assert_eq!((got.borrow().len(), units.borrow().len()), (1, 1));
    assert_eq!(h.kinds_for("w").last().unwrap(), "mag.actor_idle");
}

#[test]
fn a_failure_outside_any_firing_still_fails_the_run() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "job.Start"}), &["job.Done"]),
        declaration("sink", json!({"input": "job.Done"}), &[]),
    ]);
    let got = Received::default();
    h.behave("sink", recording(&got));
    h.behave("worker", |_, _, _| Vec::new());
    h.spawn("out", "sink", &[]);
    h.spawn("w", "worker", &[("job.Done", "out")]);
    h.deliver("w", "seed", json!({"kind": "job.Start"}));

    h.run
        .on_done(
            "w",
            Done {
                firing_id: None,
                status: Status::Failed {
                    failure: Some("mag.Failed".into()),
                    value: Some(json!({"error": "steer broke"})),
                },
                outputs: vec![Output::new(json!({"kind": "job.Done", "from": "w"}))],
            },
        )
        .unwrap();
    assert_eq!(
        h.run_failures(),
        [
            json!({"kind": "mag.run_failed", "from": "w", "failure": "mag.Failed",
            "error": "steer broke", "value": {"error": "steer broke"}})
        ],
        "a failure outside any firing fails the run"
    );
    assert_eq!(got.borrow().len(), 0, "its outputs stay ignored");
    assert_eq!(
        h.kinds_for("w").last().unwrap(),
        "mag.actor_busy",
        "it closes no firing"
    );

    h.run
        .on_done(
            "w",
            Done {
                firing_id: None,
                status: Status::Failed {
                    failure: None,
                    value: None,
                },
                outputs: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(
        h.run_failures().pop().unwrap()["error"],
        "actor 'w' failed outside any firing with mag.Failed"
    );
}

#[test]
fn a_later_answer_routes_the_output_and_settles_the_firing() {
    // The routing half of the capability round-trip: the worker answers its
    // firing only when the reply arrives.
    let mut h = harness(vec![
        declaration("worker", json!({"input": "job.Start"}), &["job.Done"]),
        declaration("sink", json!({"input": "job.Done"}), &[]),
    ]);
    let last = Received::default();
    h.behave("sink", recording(&last));
    h.behave("worker", |_, _, _| Vec::new());
    h.spawn("out", "sink", &[]);
    h.spawn("w", "worker", &[("job.Done", "out")]);

    h.deliver("w", "seed", json!({"kind": "job.Start", "x": 41}));
    assert_eq!(
        last.borrow().len(),
        0,
        "no final output before the reply arrives"
    );
    assert_eq!(h.kinds_for("w").last().unwrap(), "mag.actor_busy");

    let firing = firing_of(&h, "w");
    h.run
        .on_done(
            "w",
            settle(
                &firing,
                Status::Ok,
                vec![json!({"kind": "job.Done", "from": "w", "answer": 42})],
            ),
        )
        .unwrap();
    assert_eq!(
        last.borrow().len(),
        1,
        "final output produced after the reply"
    );
    assert_eq!(last.borrow()[0].message["answer"], 42);
    assert_eq!(h.kinds_for("w").last().unwrap(), "mag.actor_idle");
}

#[test]
fn a_product_input_fires_once_per_complete_slot_set() {
    let mut h = harness(vec![
        declaration("upstream", json!({"input": "go.Kick"}), &["mag.Unit"]),
        declaration(
            "joiner",
            json!({"joined": {"product": ["mag.Unit", "mag.Unit"]}}),
            &[],
        ),
    ]);
    let fires = Rc::new(RefCell::new(Vec::<Fire>::new()));
    {
        let fires = fires.clone();
        h.behave("joiner", move |_, firing_id, fire| {
            fires.borrow_mut().push(fire.clone());
            ok(firing_id)
        });
    }
    h.spawn("j", "joiner", &[]);
    h.spawn("u1", "upstream", &[("mag.Unit", "j")]);
    h.spawn("u2", "upstream", &[("mag.Unit", "j")]);
    // Each upstream's completed firing emits one mag.Unit.
    let unit = |h: &mut Harness, id: &str| {
        let firing = format!("firing:{id}:{}", h.events().len());
        h.run.routing.open_firing(id, &firing);
        h.run.on_done(id, ok(&firing).remove(0)).unwrap();
    };

    // Two values from u1 alone: the second queues in its slot.
    unit(&mut h, "u1");
    unit(&mut h, "u1");
    assert_eq!(
        fires.borrow().len(),
        0,
        "needs one value from each upstream"
    );

    unit(&mut h, "u2");
    assert_eq!(
        fires.borrow().len(),
        1,
        "one complete set fires exactly once"
    );
    {
        let fires = fires.borrow();
        assert_eq!(fires[0].activation.shape, InputKind::Product);
        assert_eq!(
            fires[0].activation.messages.len(),
            1,
            "one assembled product"
        );
        assert_eq!(
            fires[0].activation.messages[0].message["value"],
            json!([null, null])
        );
    }

    unit(&mut h, "u2");
    assert_eq!(
        fires.borrow().len(),
        2,
        "the leftover u1 value assembles a second set"
    );
}

#[test]
fn a_dependency_edge_delivers_the_runtime_emitted_unit_on_completion() {
    let mut h = harness(vec![
        declaration("task", json!({"input": "do.Work"}), &["work.Result"]),
        declaration("dep", json!({"input": "mag.Unit"}), &[]),
    ]);
    let fired = Received::default();
    h.behave("dep", recording(&fired));
    // The node returns a plain completion; it never emits mag.Unit.
    h.behave("task", |_, firing_id, _| ok(firing_id));
    h.spawn("d", "dep", &[]);
    h.spawn("t", "task", &[("mag.Unit", "d")]);

    h.deliver("t", "seed", json!({"kind": "do.Work"}));

    let fired = fired.borrow();
    assert_eq!(
        fired.len(),
        1,
        "the dependency fired on the upstream's completion"
    );
    assert_eq!(fired[0].tag, "mag.Unit");
    assert_eq!(
        fired[0].from.as_deref(),
        Some("t"),
        "signed with the completing id"
    );
}

#[test]
fn kill_settles_the_opened_node_and_drops_its_routing_state() {
    // The routing half of the kill case: correlation cancellation is the work
    // host's.
    let mut h = harness(vec![declaration(
        "worker",
        json!({"input": "job.Start"}),
        &["job.Done"],
    )]);
    h.behave("worker", |_, _, _| Vec::new());
    h.spawn("w", "worker", &[]);
    h.spawn("idle", "worker", &[]);
    h.deliver("w", "seed", json!({"kind": "job.Start"}));
    assert!(h.run.is_ready("w"));
    assert!(h.run.routing.nodes.machines.contains_key("w"));

    h.apply(json!({"kills": ["w", "idle"]})).unwrap();
    let kills: Vec<String> = h
        .state
        .borrow()
        .calls
        .iter()
        .filter(|call| call.starts_with("kill:"))
        .cloned()
        .collect();
    assert_eq!(
        kills,
        ["kill:w"],
        "only the opened node is settled by its host"
    );
    assert!(
        !h.run.routing.nodes.machines.contains_key("w"),
        "kill drops firing slots"
    );
    assert!(!h.run.is_ready("w"), "kill drops readiness");
    assert!(!h.run.routing.nodes.open_firings.contains_key("w"));

    h.run
        .on_done(
            "w",
            settle("firing:1", Status::Ok, vec![json!({"kind": "job.Done"})]),
        )
        .unwrap();
    let ignored: Vec<Value> = h
        .events()
        .into_iter()
        .filter(|event| event["kind"] == "mag.emission_ignored")
        .collect();
    assert_eq!(
        ignored,
        [
            json!({"kind": "mag.emission_ignored", "from": "w", "message_kind": "job.Done",
            "reason": "actor_dead"})
        ],
        "a late answer from the dead node is ignored"
    );
    h.apply(json!({"kills": ["w"]})).unwrap();
    let kill_calls = h
        .state
        .borrow()
        .calls
        .iter()
        .filter(|c| c.starts_with("kill:"))
        .count();
    assert_eq!(kill_calls, 1, "a duplicate kill settles nothing again");
}

#[test]
fn a_failure_without_a_failure_tag_fails_the_run() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "start.Kick"}), &[]),
        declaration("dep", json!({"input": "mag.Unit"}), &[]),
    ]);
    h.behave("worker", |_, firing_id, _| {
        vec![Done {
            firing_id: Some(firing_id.to_owned()),
            status: Status::Failed {
                failure: None,
                value: Some(json!({"error": "boom"})),
            },
            outputs: Vec::new(),
        }]
    });
    let units = Received::default();
    h.behave("dep", recording(&units));
    h.spawn("d", "dep", &[]);
    h.spawn("w", "worker", &[("mag.Unit", "d")]);
    h.deliver("w", "test", json!({"kind": "start.Kick"}));
    assert_eq!(
        h.run_failures(),
        [
            json!({"kind": "mag.run_failed", "from": "w", "failure": "mag.Failed",
            "error": "actor 'w' failed without naming its failure", "value": {"error": "boom"}})
        ],
        "the run fails instead of waiting on a failure nothing can route"
    );
    assert_eq!(units.borrow().len(), 0, "a failure is not a success");
    assert_eq!(h.kinds_for("w").last().unwrap(), "mag.actor_idle");
}

#[test]
fn routed_failures_route_and_unrouted_failures_fail_the_run() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "start.Kick"}), &[]),
        declaration("catcher", json!({"input": "mag.Failed"}), &[]),
        declaration("bare", json!({"input": "start.Kick"}), &[]),
        declaration("handled", json!({"input": "start.Kick"}), &[]),
    ]);
    h.behave("worker", |_, firing_id, _| {
        failed(
            firing_id,
            "mag.Failed",
            Some(json!({"error": "provider blew up"})),
        )
    });
    h.behave("bare", |_, firing_id, _| {
        failed(firing_id, "mag.Failed", None)
    });
    h.behave("handled", |_, firing_id, _| {
        failed(firing_id, "mag.Failed", Some(json!({"error": "handled"})))
    });
    let caught = Received::default();
    h.behave("catcher", recording(&caught));

    h.spawn("w", "worker", &[]);
    h.deliver("w", "test", json!({"kind": "start.Kick"}));
    assert_eq!(
        h.run_failures(),
        [
            json!({"kind": "mag.run_failed", "from": "w", "failure": "mag.Failed",
            "error": "provider blew up", "value": {"error": "provider blew up"}})
        ],
        "an unrouted failure escalates with its detail"
    );

    h.spawn("w0", "bare", &[]);
    h.deliver("w0", "test", json!({"kind": "start.Kick"}));
    let last = h.run_failures().pop().unwrap();
    assert_eq!(last["from"], "w0");
    assert_eq!(
        last["error"], "actor 'w0' failed with mag.Failed",
        "a detail-less failure still carries a readable error"
    );

    h.spawn("c", "catcher", &[]);
    h.spawn("w2", "handled", &[("mag.Failed", "c")]);
    h.deliver("w2", "test", json!({"kind": "start.Kick"}));
    assert_eq!(
        caught.borrow().len(),
        1,
        "a routed failure delivers its output"
    );
    assert_eq!(caught.borrow()[0].message["value"]["error"], "handled");
    assert!(
        h.run_failures().iter().all(|event| event["from"] != "w2"),
        "a routed failure does not fail the run"
    );
}

#[test]
fn semantic_routing_keeps_turn_messages_and_drops_transport_fields() {
    let provider_input = json!({"kind": "named", "name": "nefor.contracts.ProviderInput",
        "arguments": [], "body": {"kind": "record", "fields": [
            {"name": "content", "type": json_value()}]}});
    let mut h = harness(vec![
        declaration(
            "provider-input-producer",
            json!({"input": "test.Start"}),
            &["generic-provider.ProviderOut"],
        ),
        declaration(
            "provider-input-consumer",
            json!({"input": "generic-provider.ProviderOut"}),
            &[],
        ),
    ]);
    let received = Received::default();
    h.behave("provider-input-consumer", recording(&received));
    let consumer_in = port("consumer", "generic-provider.ProviderOut", &provider_input);
    let producer_out = port("producer", "generic-provider.ProviderOut", &provider_input);
    let mut consumer = actor(
        "consumer",
        "provider-input-consumer",
        Some(&consumer_in),
        &[],
    );
    let mut producer = actor(
        "producer",
        "provider-input-producer",
        Some(&port("producer", "test.Start", &provider_input)),
        &[&producer_out],
    );
    consumer["semantic_strict"] = json!(true);
    producer["semantic_strict"] = json!(true);
    h.apply(json!({"actors": [consumer, producer], "routes": [
        {"id": "provider", "from": producer_out, "to": consumer_in, "transforms": []}]}))
        .unwrap();

    let turn_messages = json!([{"role": "user",
        "content": {"value": {"prompt": "inspect the repository"}}}]);
    h.run.routing.open_firing("producer", "firing:producer");
    h.run
        .on_done(
            "producer",
            Done {
                firing_id: Some("firing:producer".into()),
                status: Status::Ok,
                outputs: vec![Output::new(json!({
                    "kind": "generic-provider.ProviderOut",
                    "value": {"content": {"prompt": "inspect the repository"}},
                    "messages": turn_messages,
                    "calls": [{"id": "call-1", "name": "read_file", "args": {"path": "README.md"}}],
                    "transcript_delta": [{"role": "assistant", "content": "private transcript"}],
                    "result": {"raw": "private provider response"},
                }))],
            },
        )
        .unwrap();

    assert!(
        h.state.borrow().error.is_empty(),
        "{:?}",
        h.state.borrow().error
    );
    let received = received.borrow();
    assert_eq!(received.len(), 1, "provider input routes once");
    let message = &received[0].message;
    assert_eq!(message["messages"], turn_messages, "turn messages survive");
    for field in ["calls", "transcript_delta", "result"] {
        assert!(
            message.get(field).is_none(),
            "{field} stays off the routed input"
        );
    }
}

#[test]
fn adt_outputs_route_with_the_selected_constructor_identity() {
    // The routing half of the RetryGate case: the gate's latch and
    // diagnostics are node logic, so a fake gate emits the decisions.
    let answer = descriptor("test.Answer");
    let decision = json!({"kind": "adt", "name": "nefor.retry.RetryDecision",
        "arguments": [answer], "constructors": [
            {"name": "Continue", "payload": answer},
            {"name": "Exhausted", "payload": answer}]});
    for maximum in [0usize, 1, 3] {
        let mut h = harness(vec![
            declaration(
                "retry-gate",
                json!({"input": "nefor.retry.Input"}),
                &["nefor.retry.Result"],
            ),
            declaration("retry-sink", json!({"input": "nefor.retry.Result"}), &[]),
        ]);
        let received = Received::default();
        h.behave("retry-sink", recording(&received));
        let mut seen = 0;
        h.behave("retry-gate", move |_, firing_id, fire| {
            seen += 1;
            let constructor = if seen <= maximum {
                "Continue"
            } else {
                "Exhausted"
            };
            let value = fire.activation.messages[0].message["value"].clone();
            emit(
                firing_id,
                vec![json!({"kind": "nefor.retry.Result",
                    "value": {"constructor": constructor, "value": value}})],
            )
        });
        let sink_in = port("sink", "nefor.retry.Result", &decision);
        let gate_out = port("gate", "nefor.retry.Result", &decision);
        let mut sink = actor("sink", "retry-sink", Some(&sink_in), &[]);
        let mut gate = actor(
            "gate",
            "retry-gate",
            Some(&port("gate", "nefor.retry.Input", &answer)),
            &[&gate_out],
        );
        sink["semantic_strict"] = json!(true);
        gate["semantic_strict"] = json!(true);
        h.apply(json!({"actors": [sink, gate], "routes": [
            {"id": "decision", "from": gate_out, "to": sink_in, "transforms": []}]}))
            .unwrap();

        let payloads: Vec<Value> = (1..=maximum + 1)
            .map(|index| json!({"maximum": maximum, "index": index}))
            .collect();
        for payload in &payloads {
            h.deliver(
                "gate",
                "source",
                json!({"kind": "nefor.retry.Input", "value": payload}),
            );
        }
        let received = received.borrow();
        assert_eq!(
            received.len(),
            maximum + 1,
            "one decision per accepted value"
        );
        for (index, message) in received.iter().enumerate() {
            let constructor = if index < maximum {
                "Continue"
            } else {
                "Exhausted"
            };
            assert_eq!(message.tag, "nefor.retry.Result");
            assert_eq!(message.message["value"]["constructor"], constructor);
            assert_eq!(
                message.message["value"]["value"], payloads[index],
                "payload intact"
            );
            assert_eq!(
                message.arrival.constructor_id,
                Some(semantic::constructor(&decision, constructor).unwrap().id),
                "routing derives the selected constructor identity"
            );
        }
        assert!(
            h.state.borrow().error.is_empty(),
            "canonical decisions pass strict routing"
        );
    }
}

// ---- activity_test.lua ----------------------------------------------------

fn busy_idle_order(h: &Harness) -> Vec<String> {
    h.events()
        .iter()
        .filter(|event| event["kind"] == "mag.actor_busy" || event["kind"] == "mag.actor_idle")
        .map(|event| {
            format!(
                "{}:{}",
                event["kind"].as_str().unwrap(),
                event["id"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn sync_actors_alternate_busy_and_idle_per_activation() {
    let mut h = harness(vec![
        declaration("worker", json!({"input": "seed.In"}), &[]),
        declaration("follower", json!({"input": "mag.Unit"}), &[]),
    ]);
    {
        let state = h.state.clone();
        h.behave("worker", move |_, firing_id, _| {
            state.borrow_mut().now += 40;
            ok(firing_id)
        });
    }
    h.behave("follower", |_, firing_id, _| ok(firing_id));
    let w_in = port("w", "seed.In", &descriptor("seed.In"));
    let w_unit = port("w", "mag.Unit", &descriptor("mag.Unit"));
    let f_in = port("f", "mag.Unit", &descriptor("mag.Unit"));
    h.apply(json!({
        "actors": [actor("w", "worker", Some(&w_in), &[&w_unit]),
            actor("f", "follower", Some(&f_in), &[])],
        "routes": [{"id": "w:mag.Unit:f", "from": w_unit, "to": f_in, "transforms": []}],
        "messages": [initial(&w_in, json!({"kind": "seed.In"}))],
    }))
    .unwrap();

    let w = h.events_for("w");
    assert_eq!(
        h.kinds_for("w"),
        [
            "mag.actor_spawned",
            "mag.actor_ready",
            "mag.actor_busy",
            "mag.actor_idle"
        ],
        "spawned, ready at opening, busy at activation, idle at the sync settle"
    );
    assert_eq!(w[3]["busy_ms"], 40, "busy_ms spans the deliver window");
    assert_eq!(
        busy_idle_order(&h),
        [
            "mag.actor_busy:w",
            "mag.actor_idle:w",
            "mag.actor_busy:f",
            "mag.actor_idle:f"
        ],
        "the dependent goes busy after the upstream's idle"
    );

    h.apply(json!({"messages": [initial(&w_in, json!({"kind": "seed.In"}))]}))
        .unwrap();
    let kinds = h.kinds_for("w");
    assert_eq!(kinds.len(), 6, "exactly one busy/idle pair per activation");
    assert_eq!(kinds[4], "mag.actor_busy");
    assert_eq!(kinds[5], "mag.actor_idle");
}

fn pending_actor(h: &mut Harness, id: &str) {
    h.behave("pending", |_, _, _| Vec::new());
    let input = port(id, "seed.In", &descriptor("seed.In"));
    h.apply(json!({"actors": [actor(id, "pending", Some(&input), &[])],
        "messages": [initial(&input, json!({"kind": "seed.In"}))]}))
        .unwrap();
}

#[test]
fn a_pending_firing_stays_busy_until_a_later_answer_settles_it() {
    // A capability reply (activity case b) and a `mag.complete` emitted later
    // (case c) both reach routing as a later done naming the firing.
    for wait in [250, 70] {
        let mut h = harness(vec![declaration(
            "pending",
            json!({"input": "seed.In"}),
            &[],
        )]);
        pending_actor(&mut h, "c");
        assert_eq!(
            h.kinds_for("c").last().unwrap(),
            "mag.actor_busy",
            "a pending completion leaves the actor busy"
        );
        h.advance(wait);
        let firing = firing_of(&h, "c");
        h.run
            .on_done("c", settle(&firing, Status::Ok, Vec::new()))
            .unwrap();
        let last = h.events_for("c").pop().unwrap();
        assert_eq!(
            last["kind"], "mag.actor_idle",
            "the later settle emits idle"
        );
        assert_eq!(last["busy_ms"], wait, "busy_ms spans activation to settle");
    }
}

#[test]
fn failed_settles_still_emit_idle() {
    let flaky = || declaration("flaky", json!({"input": "seed.In"}), &["flaky.Err"]);
    let raise = |_: &str, firing_id: &str, _: &Fire| {
        failed(firing_id, "flaky.Err", Some(json!({"error": "boom"})))
    };
    let mut h = harness(vec![
        flaky(),
        declaration("catcher", json!({"input": "flaky.Err"}), &[]),
    ]);
    h.behave("flaky", raise);
    h.behave("catcher", |_, firing_id, _| ok(firing_id));
    let flaky_in = port("flaky", "seed.In", &descriptor("seed.In"));
    let flaky_err = port("flaky", "flaky.Err", &descriptor("flaky.Err"));
    let catch_in = port("catch", "flaky.Err", &descriptor("flaky.Err"));
    h.apply(json!({
        "actors": [actor("flaky", "flaky", Some(&flaky_in), &[&flaky_err]),
            actor("catch", "catcher", Some(&catch_in), &[])],
        "routes": [{"id": "err", "from": flaky_err, "to": catch_in, "transforms": []}],
        "messages": [initial(&flaky_in, json!({"kind": "seed.In"}))],
    }))
    .unwrap();
    assert_eq!(
        h.kinds_for("flaky").last().unwrap(),
        "mag.actor_idle",
        "routed failure idles"
    );
    assert_eq!(h.opened("catch"), 1, "the failure reached the catcher");

    let mut h = harness(vec![flaky()]);
    h.behave("flaky", raise);
    let solo_in = port("solo", "seed.In", &descriptor("seed.In"));
    let solo_err = port("solo", "flaky.Err", &descriptor("flaky.Err"));
    h.apply(json!({
        "actors": [actor("solo", "flaky", Some(&solo_in), &[&solo_err])],
        "messages": [initial(&solo_in, json!({"kind": "seed.In"}))],
    }))
    .unwrap();
    assert_eq!(
        h.kinds_for("solo").last().unwrap(),
        "mag.actor_idle",
        "unrouted failure idles"
    );
    assert!(
        h.run_failures().iter().any(|event| event["from"] == "solo"),
        "the unrouted failure still fails the run"
    );
}

// ---- lazy_construct_test.lua ----------------------------------------------

fn assemble(slot: usize) -> Value {
    let pair = json!({"kind": "product", "items": [string_type(), string_type()]});
    json!({"constructor": "Assemble", "value": {"inputs": [string_type(), string_type()],
        "output": pair, "slot": slot, "path": ["joined"]}})
}

#[test]
fn a_product_destination_opens_only_when_its_assembly_completes() {
    let mut h = harness(vec![
        declaration("upstream", json!({"input": "seed.In"}), &["l.Out", "r.Out"]),
        declaration("joiner", json!({"joined": "joined.In"}), &[]),
    ]);
    h.behave("upstream", |id, firing_id, _| {
        let (side, value) = if id == "u1" {
            ("l.Out", "left")
        } else {
            ("r.Out", "right")
        };
        emit(
            firing_id,
            vec![json!({"kind": side, "value": value, "semantic_value": value})],
        )
    });
    let fired = Rc::new(RefCell::new(Vec::<Fire>::new()));
    {
        let fired = fired.clone();
        h.behave("joiner", move |_, firing_id, fire| {
            fired.borrow_mut().push(fire.clone());
            ok(firing_id)
        });
    }
    let string = string_type();
    let pair = json!({"kind": "product", "items": [string_type(), string_type()]});
    let (u1_in, u2_in) = (
        port("u1", "seed.In", &string),
        port("u2", "seed.In", &string),
    );
    let (left, right) = (port("u1", "l.Out", &string), port("u2", "r.Out", &string));
    let joined = port("j", "joined.In", &pair);
    h.apply(json!({
        "actors": [actor("u1", "upstream", Some(&u1_in), &[&left]),
            actor("u2", "upstream", Some(&u2_in), &[&right]),
            actor("j", "joiner", Some(&joined), &[])],
        "routes": [
            {"id": "left-joined", "from": left, "to": joined, "transforms": [assemble(0)]},
            {"id": "right-joined", "from": right, "to": joined, "transforms": [assemble(1)]}],
    }))
    .unwrap();
    assert!(
        h.state.borrow().calls.is_empty(),
        "registration opens nothing"
    );

    h.apply(json!({"messages": [typed_initial(&u1_in, "go")]}))
        .unwrap();
    assert_eq!(h.opened("u1"), 1, "the activated source opens");
    assert_eq!(h.opened("j"), 0, "a partial assembly does not open");
    assert_eq!(fired.borrow().len(), 0);

    h.apply(json!({"messages": [typed_initial(&u2_in, "go")]}))
        .unwrap();
    assert_eq!(h.opened("j"), 1, "the completing route opens the joiner");
    let fired = fired.borrow();
    assert_eq!(fired.len(), 1, "one complete cohort fires exactly once");
    assert_eq!(fired[0].activation.shape, InputKind::Product);
    assert_eq!(
        fired[0].activation.messages.len(),
        1,
        "one assembled product"
    );
    assert_eq!(
        fired[0].activation.messages[0].message["value"],
        json!(["left", "right"])
    );
}

#[test]
fn single_and_union_declared_nodes_open_on_their_first_input() {
    let mut h = harness(vec![
        declaration("solo", json!({"input": "seed.In"}), &[]),
        declaration("either", json!({"boundary": ["a.In", "b.In"]}), &[]),
    ]);
    let got = Received::default();
    h.behave("solo", recording(&got));
    h.behave("either", recording(&got));
    let string = string_type();
    let (solo_in, either_in) = (port("s", "seed.In", &string), port("u", "b.In", &string));
    h.apply(json!({
        "actors": [actor("s", "solo", Some(&solo_in), &[]), actor("u", "either", Some(&either_in), &[])],
        "messages": [typed_initial(&solo_in, "one"), typed_initial(&either_in, "two")],
    }))
    .unwrap();
    assert_eq!(h.opened("s"), 1, "single opens on its first message");
    assert_eq!(h.opened("u"), 1, "union opens on the arriving variant");
    {
        let got = got.borrow();
        assert_eq!(got.len(), 2, "both actors fired once");
        assert_eq!(got[0].message["value"], "one");
        assert_eq!(got[1].tag, "b.In", "the activation keeps the input wire");
    }
    for id in ["s", "u"] {
        let kinds = h.kinds_for(id);
        assert_eq!(
            kinds[0], "mag.actor_spawned",
            "{id}: spawned precedes ready"
        );
        assert_eq!(
            kinds[1], "mag.actor_ready",
            "{id}: ready at the first activation"
        );
    }
    h.apply(json!({"messages": [typed_initial(&solo_in, "two")]}))
        .unwrap();
    assert_eq!(h.opened("s"), 1, "a later activation does not reopen");
    assert_eq!(got.borrow()[2].message["value"], "two");
}

#[test]
fn a_kill_before_opening_drops_the_spec_and_later_sends_do_nothing() {
    let mut h = harness(vec![declaration("idle", json!({"input": "seed.In"}), &[])]);
    h.behave("idle", |_, firing_id, _| ok(firing_id));
    let input = port("x", "seed.In", &string_type());
    let spec = actor("x", "idle", Some(&input), &[]);
    h.apply(json!({"actors": [spec.clone()]})).unwrap();
    assert_eq!(h.run.inventory().state_of("x"), Lifecycle::Alive);
    assert!(
        h.state.borrow().calls.is_empty(),
        "no opening without activation"
    );

    h.apply(json!({"kills": ["x"]})).unwrap();
    assert_eq!(h.run.inventory().state_of("x"), Lifecycle::Dead);
    assert!(
        h.state.borrow().calls.is_empty(),
        "no kill call without an instance"
    );
    assert_eq!(
        h.kinds_for("x"),
        ["mag.actor_spawned", "mag.actor_killed"],
        "no ready"
    );

    h.apply(json!({"messages": [typed_initial(&input, "late")]}))
        .unwrap();
    assert!(
        h.state.borrow().calls.is_empty(),
        "a dead target neither opens nor fires"
    );

    h.apply(json!({"actors": [spec]})).unwrap();
    assert_eq!(
        h.run.inventory().state_of("x"),
        Lifecycle::Dead,
        "no revival"
    );
    assert!(h.state.borrow().calls.is_empty());
}

#[test]
fn a_delta_route_to_an_existing_actor_opens_it_only_when_a_value_arrives() {
    let mut h = harness(vec![
        declaration("producer", json!({"input": "seed.In"}), &["value.Out"]),
        declaration("consumer", json!({"input": "value.In"}), &[]),
    ]);
    h.behave("producer", |_, firing_id, _| {
        emit(
            firing_id,
            vec![json!({"kind": "value.Out", "value": "delta", "semantic_value": "delta"})],
        )
    });
    let received = Received::default();
    h.behave("consumer", recording(&received));
    let string = string_type();
    let consumer_in = port("consumer", "value.In", &string);
    h.apply(json!({"actors": [actor("consumer", "consumer", Some(&consumer_in), &[])]}))
        .unwrap();
    assert_eq!(h.opened("consumer"), 0);

    let producer_in = port("producer", "seed.In", &string);
    let producer_out = port("producer", "value.Out", &string);
    h.apply(json!({
        "actors": [actor("producer", "producer", Some(&producer_in), &[&producer_out])],
        "routes": [{"id": "delta-to-existing", "from": producer_out, "to": consumer_in,
            "transforms": []}],
        "messages": [typed_initial(&producer_in, "go")],
    }))
    .unwrap();
    assert_eq!(
        h.opened("consumer"),
        1,
        "the delta-produced value opens the existing actor"
    );
    assert_eq!(received.borrow()[0].message["value"], "delta");
}

#[test]
fn a_routed_alternative_that_never_receives_never_opens() {
    let mut h = harness(vec![
        declaration(
            "entry",
            json!({"input": "seed.In"}),
            &["hop.Ping", "alt.Out"],
        ),
        declaration("terminal", json!({"final": "hop.Ping"}), &[]),
        declaration("summarizer", json!({"input": "alt.Out"}), &[]),
    ]);
    h.behave("entry", |_, firing_id, _| {
        emit(
            firing_id,
            vec![json!({"kind": "hop.Ping", "value": "done", "semantic_value": "done"})],
        )
    });
    h.behave("terminal", |_, firing_id, _| ok(firing_id));
    h.behave("summarizer", |_, firing_id, _| ok(firing_id));
    let string = string_type();
    let entry_in = port("entry", "seed.In", &string);
    let (happy, alternate) = (
        port("entry", "hop.Ping", &string),
        port("entry", "alt.Out", &string),
    );
    let (sink_in, exhaust_in) = (
        port("sink", "hop.Ping", &string),
        port("exhaust", "alt.Out", &string),
    );
    h.apply(json!({
        "actors": [actor("entry", "entry", Some(&entry_in), &[&happy, &alternate]),
            actor("sink", "terminal", Some(&sink_in), &[]),
            actor("exhaust", "summarizer", Some(&exhaust_in), &[])],
        "routes": [
            {"id": "happy", "from": happy, "to": sink_in, "transforms": []},
            {"id": "alternate", "from": alternate, "to": exhaust_in, "transforms": []}],
        "messages": [typed_initial(&entry_in, "go")],
    }))
    .unwrap();
    assert_eq!(h.opened("entry"), 1);
    assert_eq!(h.opened("sink"), 1);
    assert_eq!(
        h.opened("exhaust"),
        0,
        "the never-activated actor never opens"
    );
    assert_eq!(
        h.kinds_for("exhaust"),
        ["mag.actor_spawned"],
        "never readied"
    );
    assert_eq!(h.run.inventory().state_of("exhaust"), Lifecycle::Alive);
}

// ---- topology_lua.rs "kernel status outputs" --------------------------------

#[test]
fn kernel_status_outputs_observe_terminal_boundaries_once() {
    for failure in [false, true] {
        let wire = if failure { "test.Failure" } else { "mag.Unit" };
        let descriptor = if failure {
            string_type()
        } else {
            json!({"kind": "primitive", "name": "Unit"})
        };
        let port = port("worker", wire, &descriptor);
        let mut h = harness(vec![declaration(
            "worker",
            json!({"input": "seed.In"}),
            &[],
        )]);
        h.apply(json!({"actors": [actor("worker", "worker", None, &[&port])]}))
            .unwrap();
        let boundary = json!({"type": descriptor, "type_id": port["type_id"],
            "leaves": [{"port": port, "steps": []}], "through": []});
        let state = h
            .run
            .topology()
            .preflight(
                &json!({"actors": [], "routes": [], "messages": [], "result": {"from": boundary}}),
                &[ActorPorts::from_json(&json!({"id": "worker", "outputs": [port]})).unwrap()],
            )
            .unwrap();
        h.run.topology_mut().install(&state);
        h.run.topology_mut().set_result(state.result.clone());

        let counts = Rc::new(RefCell::new((0usize, 0usize)));
        {
            let counts = counts.clone();
            h.run.routing.hooks.observe_output = Box::new(
                move |topology: &mut Topology, occurrence: &mut Occurrence<'_>| {
                    counts.borrow_mut().1 += 1;
                    assert_eq!(
                        occurrence.observed()["arrival_id"],
                        json!(occurrence.arrival().arrival_id)
                    );
                    let settlements = topology
                        .observe_result(
                            occurrence.sender(),
                            occurrence.wire(),
                            occurrence.arrival(),
                        )
                        .unwrap();
                    for settlement in &settlements {
                        counts.borrow_mut().0 += 1;
                        let expected = failure.then(|| json!("interrupted"));
                        assert_eq!(settlement.result.get("value").cloned(), expected);
                    }
                    Observed::Accepted {
                        terminal: !settlements.is_empty(),
                    }
                },
            );
        }
        let status = if failure {
            Status::Failed {
                failure: Some(wire.into()),
                value: Some(json!("interrupted")),
            }
        } else {
            Status::Ok
        };
        h.run.apply_completion("worker", status).unwrap();
        assert_eq!(
            *counts.borrow(),
            (1, 1),
            "status output settles exactly once"
        );
        assert!(h.run_failures().is_empty());
        assert!(
            h.state.borrow().calls.is_empty(),
            "a terminal-only output dispatches nothing"
        );

        h.run.topology_mut().set_result(None);
        h.run
            .apply_completion(
                "worker",
                Status::Failed {
                    failure: Some(wire.into()),
                    value: Some(json!("unhandled")),
                },
            )
            .unwrap();
        assert_eq!(
            h.run_failures().len(),
            1,
            "an unreachable failure fails the run"
        );
    }
}

/// Ported from `observability_test.lua`: one value fanned out to two
/// consumers is one published arrival, and every firing names the arrival it
/// consumed.
#[test]
fn a_fanned_out_output_is_published_once_and_firings_reference_it() {
    let mut h = harness(vec![
        declaration("endpoint", json!({"named": "stub.In"}), &["stub.Out"]),
        declaration("sink", json!({"input": "stub.Out"}), &[]),
    ]);
    h.behave("endpoint", |id, firing_id, fire| {
        let value = fire.activation.messages[0].message["value"].clone();
        emit(
            firing_id,
            vec![json!({"kind": "stub.Out", "from": id, "value": value})],
        )
    });
    h.behave("sink", |_, firing_id, _| ok(firing_id));
    h.spawn("D1", "sink", &[]);
    h.spawn("D2", "sink", &[]);
    let endpoint = h.spawn("E", "endpoint", &[("stub.Out", "D1"), ("stub.Out", "D2")]);
    h.apply(json!({"messages": [typed_initial(&endpoint["input"], "full-value")]}))
        .unwrap();

    let events = h.events();
    let arrivals: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == "mag.arrival")
        .collect();
    let firings: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == "mag.firing")
        .collect();
    assert_eq!(
        arrivals.len(),
        2,
        "input and output are each published once"
    );
    assert_eq!(firings.len(), 3);
    assert_eq!(
        firings[0]["arrivals"][0]["arrival_id"], arrivals[0]["arrival_id"],
        "the firing names the input arrival"
    );
    assert_eq!(arrivals[1]["wire"], "stub.Out", "the declared output wire");
    assert_eq!(
        arrivals[1]["value"]["value"], "full-value",
        "the output fact is whole, not clipped"
    );
    for consumer in &firings[1..] {
        assert_eq!(
            consumer["arrivals"][0]["arrival_id"], arrivals[1]["arrival_id"],
            "each fan-out consumer names the one output arrival"
        );
    }
    assert!(
        arrivals[1].get("binding").is_none(),
        "a shared fact has no consumer alias"
    );
}

/// A semantic-strict producer whose `Out` wire carries
/// `nefor.dynamic.DynamicList<String>`, or `String` when not `dynamic`.
fn strict_producer(dynamic: bool) -> Harness {
    let mut h = harness(vec![declaration(
        "producer",
        json!({"input": "start.Kick"}),
        &["Out"],
    )]);
    let ty = if dynamic {
        json!({"kind": "named", "name": "nefor.dynamic.DynamicList",
            "arguments": [string_type()], "body": json_value()})
    } else {
        string_type()
    };
    let mut actor = actor(
        "producer",
        "producer",
        Some(&port("producer", "start.Kick", &descriptor("start.Kick"))),
        &[&port("producer", "Out", &ty)],
    );
    actor["semantic_strict"] = json!(true);
    h.apply(json!({"actors": [actor]})).unwrap();
    h
}

fn item(value: Value, index: u64) -> Value {
    json!({"value": value, "collection_seq": 1,
        "dynamic": {"kind": "item", "collection": "c", "index": index}})
}

fn completion(seq: u64, collection: &str, count: u64) -> Value {
    json!({"collection_seq": seq,
        "dynamic": {"kind": "complete", "collection": collection, "count": count}})
}

/// Ported from `tests/dynamic_list_lua.rs`.
#[test]
fn strict_routing_enforces_the_whole_dynamic_protocol() {
    let check = |h: &mut Harness, payload: Value| {
        h.run
            .routing
            .factory_output_fields("producer", Some("Out"), &payload)
    };
    let error = |h: &mut Harness, payload: Value| check(h, payload).unwrap_err();

    let mut ordered = strict_producer(true);
    check(&mut ordered, item(json!("a"), 0)).unwrap();
    check(&mut ordered, item(json!("b"), 1)).unwrap();
    check(&mut ordered, completion(1, "c", 2)).unwrap();
    let after = error(&mut ordered, item(json!("late"), 2));
    assert!(after.contains("after DynamicList completion"), "{after}");

    let skipped = error(&mut strict_producer(true), item(json!("b"), 1));
    assert!(skipped.contains("noncontiguous"), "{skipped}");

    let mut wrong_count = strict_producer(true);
    check(&mut wrong_count, item(json!("a"), 0)).unwrap();
    let count = error(&mut wrong_count, completion(1, "c", 2));
    assert!(count.contains("invalid DynamicList completion"), "{count}");

    let malformed = error(&mut strict_producer(true), item(json!(4), 0));
    assert!(
        malformed.contains("malformed DynamicList item"),
        "{malformed}"
    );

    let not_dynamic = error(&mut strict_producer(false), json!({"value": 4}));
    assert!(
        not_dynamic.contains("malformed semantic value"),
        "{not_dynamic}"
    );
}

/// Ported from `tests/dynamic_list_lua.rs`: empty collections are
/// completion markers alone; the routed arrival carries their sequence, the
/// value does not, and a sequence already completed is refused.
#[test]
fn empty_dynamic_collections_advance_the_stream_and_stale_sequences_fail() {
    let mut h = strict_producer(true);
    for seq in 1..=64 {
        let fields = h
            .run
            .routing
            .factory_output_fields(
                "producer",
                Some("Out"),
                &completion(seq, &format!("empty-{seq}"), 0),
            )
            .unwrap();
        assert_eq!(fields.collection_seq, Some(seq));
        assert!(fields.payload.get("collection_seq").is_none());
    }
    let stale = h
        .run
        .routing
        .factory_output_fields("producer", Some("Out"), &completion(17, "empty-17", 0))
        .unwrap_err();
    assert!(stale.contains("after DynamicList completion"), "{stale}");
}
