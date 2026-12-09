//! Run-lifecycle cases ported from `tests/lua/mag-kernel/multi_run_test.lua`,
//! `observability_test.lua` (the observer half) and
//! `feedback_persistence_predicate_test.lua`, plus the run-lifecycle paths the
//! Lua suites reached only through the real work host: settlement, operations,
//! host ports, deferred replies, resume and interrupts. A fake work host
//! stands in for work.lua: each factory's behavior answers a firing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::feedback::{image_references, stock_right_destination};
use super::*;
use crate::graph::run::{Output, Status};
use crate::graph::topology::{Port, Preflight, Route, Transform};
use crate::graph::value::{DiscardToken, FeedbackToken, TypedArrival};
use crate::graph::work::Admission;

// ---- fake work host ---------------------------------------------------------

/// What one run's fake host keeps between calls.
struct FakeState {
    run_id: String,
    scope: String,
    services: RunServices,
    /// Open capability requests: id -> (actor, firing, output wire).
    requests: BTreeMap<String, (String, String, String)>,
    /// Deferred replies: reply id -> outside-fed input actor.
    deferred: BTreeMap<String, String>,
    next_request: u64,
}

impl FakeState {
    /// Opens a capability request answered later by `bus_response`.
    fn request(&mut self, actor: &str, firing_id: &str, wire: &str) -> String {
        self.next_request += 1;
        let id = format!("{}/cap-{}", self.scope, self.next_request);
        self.requests.insert(
            id.clone(),
            (actor.to_owned(), firing_id.to_owned(), wire.to_owned()),
        );
        self.services
            .bus(event("tool.invoke", json!({"id": id, "from": actor})));
        id
    }
}

type Behavior = Box<dyn FnMut(&mut FakeState, &str, &str, &Fire) -> Vec<Done>>;

/// One `consumed_outputs` call.
type Consumed = BTreeSet<(String, String)>;

#[derive(Clone, Default)]
struct World {
    calls: Rc<RefCell<Vec<String>>>,
    behaviors: Rc<RefCell<HashMap<String, Behavior>>>,
    bindings: Rc<RefCell<Value>>,
    consumed: Rc<RefCell<Vec<Consumed>>>,
}

impl World {
    fn behave(
        &self,
        factory: &str,
        behavior: impl FnMut(&mut FakeState, &str, &str, &Fire) -> Vec<Done> + 'static,
    ) {
        self.behaviors
            .borrow_mut()
            .insert(factory.to_owned(), Box::new(behavior));
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn record(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }
}

struct FakeWork {
    world: World,
    state: FakeState,
    factories: HashMap<String, String>,
}

impl FakeWork {
    fn record(&self, call: &str) {
        self.world.record(format!("{}:{call}", self.state.run_id));
    }
}

impl WorkHost for FakeWork {
    fn open(&mut self, record: &ActorRecord, _answers: &mut Vec<Done>) -> Result<(), String> {
        self.record(&format!("open:{}", record.id));
        if record.factory == "broken" {
            return Err("no constructor".into());
        }
        self.factories
            .insert(record.id.clone(), record.factory.clone());
        Ok(())
    }

    fn fire(&mut self, id: &str, firing_id: &str, fire: &Fire, answers: &mut Vec<Done>) {
        self.record(&format!("fire:{id}"));
        let factory = self.factories.get(id).cloned().unwrap_or_default();
        let mut behaviors = self.world.behaviors.borrow_mut();
        if let Some(behavior) = behaviors.get_mut(&factory) {
            answers.extend(behavior(&mut self.state, id, firing_id, fire));
        }
    }

    fn resume(&mut self, id: &str, firing_id: &str, message: &Value, answers: &mut Vec<Done>) {
        self.record(&format!("resume:{id}:{message}"));
        answers.push(Done {
            firing_id: Some(firing_id.to_owned()),
            status: Some(Status::Ok),
            outputs: Vec::new(),
        });
    }

    fn kill(&mut self, id: &str) {
        self.record(&format!("kill:{id}"));
        self.state.requests.retain(|_, (actor, _, _)| actor != id);
    }
}

impl WorkRun for FakeWork {
    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &str, _: &mut Vec<Answer>) {
        self.record(&format!("discard:{}:{reason}", token.0));
    }

    fn arrival_routed(&mut self, token: FeedbackToken, _: &mut Vec<Answer>) {
        self.record(&format!("routed:{}", token.0));
    }

    fn claim_arrival(
        &mut self,
        sender: &str,
        _wire: &str,
        _output: &Map<String, Value>,
        _arrival: &TypedArrival,
        _ordinal: u64,
        destination: Option<&str>,
    ) -> Option<FeedbackToken> {
        destination.map(|destination| {
            self.record(&format!("claim:{sender}:{destination}"));
            FeedbackToken(7)
        })
    }

    fn consumed_outputs(&mut self, consumed: &BTreeSet<(String, String)>) {
        self.world.consumed.borrow_mut().push(consumed.clone());
    }

    fn steer(&mut self, id: &str, message: &Value, _: &mut Vec<Answer>) -> bool {
        self.record(&format!("steer:{id}:{message}"));
        true
    }

    fn interrupt(&mut self, failure: &str, answers: &mut Vec<Answer>) -> u64 {
        let requests = std::mem::take(&mut self.state.requests);
        for (id, (actor, firing_id, _)) in &requests {
            self.state
                .services
                .bus(event("tool.cancel", json!({"id": id})));
            answers.push(Answer {
                node: actor.clone(),
                done: Done {
                    firing_id: Some(firing_id.clone()),
                    status: Some(Status::Failed {
                        failure: Some("interrupted".into()),
                        value: Some(json!({"error": failure})),
                    }),
                    outputs: Vec::new(),
                },
            });
        }
        requests.len() as u64
    }

    fn bus_observation(&mut self, observation: &Map<String, Value>) -> Settled {
        Settled {
            claimed: self.state.requests.contains_key(
                observation
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            ..Settled::default()
        }
    }

    fn bus_response(&mut self, response: &Map<String, Value>) -> Settled {
        let id = response
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some((actor, firing_id, wire)) = self.state.requests.remove(id) else {
            return Settled::default();
        };
        let value = response.get("result").cloned().unwrap_or(Value::Null);
        Settled {
            claimed: true,
            answers: vec![Answer {
                node: actor,
                done: Done {
                    firing_id: Some(firing_id),
                    status: Some(Status::Ok),
                    outputs: vec![Output::new(json!({"kind": wire, "value": value}))],
                },
            }],
            admissions: Vec::new(),
        }
    }

    fn bus_deferred_reply(&mut self, reply: &Map<String, Value>) -> Settled {
        let id = reply.get("id").and_then(Value::as_str).unwrap_or_default();
        let Some(actor) = self.state.deferred.remove(id) else {
            return Settled::default();
        };
        Settled {
            claimed: true,
            answers: Vec::new(),
            admissions: vec![Admission {
                reply_id: id.to_owned(),
                actor,
                value: reply.get("value").cloned().unwrap_or(Value::Null),
            }],
        }
    }

    fn record_prepared_write(&mut self, id: &str, _output: &Value) -> Option<Map<String, Value>> {
        self.state
            .requests
            .contains_key(id)
            .then(|| event("mag.diagnostic", json!({"from": "worker"})))
    }

    fn event(&mut self, from: &str, body: &Map<String, Value>, _: &mut Vec<Answer>) -> bool {
        self.record(&format!("event:{from}"));
        body.get("run_id").and_then(Value::as_str) == Some(self.state.run_id.as_str())
    }

    fn pump(&mut self, _answers: &mut Vec<Answer>) {}

    fn pump_feedback(&mut self) -> bool {
        false
    }

    fn flush_feedback(&mut self) {
        self.record("flush");
    }

    fn image_bindings(&self) -> Value {
        self.world.bindings.borrow().clone()
    }

    fn take_failure(&mut self) -> Option<String> {
        None
    }

    fn close(&mut self) {
        self.record("close");
    }
}

struct FakeRuns(World);

impl WorkRuns for FakeRuns {
    type Run = FakeWork;

    fn open(&mut self, meta: &RunMeta, services: RunServices) -> Result<FakeWork, String> {
        Ok(FakeWork {
            world: self.0.clone(),
            state: FakeState {
                run_id: meta.run_id.clone(),
                scope: meta.scope.clone(),
                services,
                requests: BTreeMap::new(),
                deferred: BTreeMap::new(),
                next_request: 0,
            },
            factories: HashMap::new(),
        })
    }

    fn session_boundary(
        &mut self,
        from: &str,
        body: &Map<String, Value>,
        runs: &mut [&mut FakeWork],
    ) -> Result<bool, String> {
        if body.get("kind").and_then(Value::as_str) != Some("sessions.session_start") {
            return Ok(false);
        }
        self.0.record(format!("boundary:{from}:{}", runs.len()));
        Ok(true)
    }
}

#[derive(Clone, Default)]
struct Files(Rc<RefCell<BTreeMap<String, Vec<u8>>>>);

impl OutputSink for Files {
    fn mkdir_p(&mut self, _dir: &str) -> bool {
        true
    }

    fn write_new(&mut self, path: &str, bytes: &[u8], _atomic: bool) -> Result<(), String> {
        let mut files = self.0.borrow_mut();
        if files.contains_key(path) {
            return Err("already_exists".into());
        }
        files.insert(path.to_owned(), bytes.to_vec());
        Ok(())
    }
}

impl Files {
    fn read(&self, path: &str) -> Value {
        serde_json::from_slice(&self.0.borrow()[path]).unwrap()
    }
}

// ---- fixtures ---------------------------------------------------------------

fn approval() -> Value {
    json!({"noun": "test node", "permission": {"kind": "noop"},
        "judge": {"kind": "noop"}, "cancel": {"kind": "noop"}})
}

fn declaration(name: &str, input: &str, outputs: &[&str]) -> Value {
    json!({"name": name, "params": {}, "inputs": {"input": input}, "outputs": outputs,
        "approval": approval()})
}

fn registry() -> &'static Registry {
    let mut registry = Registry::new();
    for declaration in [
        declaration("worker", "w.In", &["w.Out", "w.Mid", "w.Fail"]),
        declaration("asker", "w.In", &["w.Out", "w.Mid"]),
        declaration("broken", "w.In", &["w.Out", "w.Mid"]),
        declaration("run-tool", "w.In", &["generic-tool.ToolHandle"]),
        declaration("host-port", "nefor.graph.Value", &["nefor.graph.Value"]),
        {
            let mut grown = declaration("grown", "w.In", &["w.Out"]);
            grown["template"] = json!({"relocations": []});
            grown
        },
    ] {
        registry.register(declaration).unwrap();
    }
    Box::leak(Box::new(registry))
}

fn string_type() -> Value {
    json!({"kind": "primitive", "name": "String"})
}

fn port(id: &str, wire: &str, ty: &Value) -> Value {
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": id}},
        "wire": wire, "type": ty, "type_id": semantic::id(ty).unwrap()})
}

fn actor(id: &str, factory: &str) -> Value {
    let string = string_type();
    json!({"id": id, "factory": factory, "type_arguments": [], "params": {},
        "input": port(id, "w.In", &string),
        "outputs": [port(id, "w.Out", &string), port(id, "w.Mid", &string)]})
}

fn types() -> Value {
    let string = string_type();
    json!({semantic::id(&string).unwrap(): string})
}

fn initial(to: &Value, value: &str) -> Value {
    json!({"to": to, "semantic_type": to["type"], "semantic_type_id": to["type_id"],
        "transforms": [], "content": {"kind": to["wire"], "value": value}})
}

fn boundary(leaves: Value) -> Value {
    let string = string_type();
    json!({"from": {"type": string, "type_id": semantic::id(&string).unwrap(),
        "leaves": leaves, "through": []}})
}

/// One `worker` actor fed "go", whose `w.Out` settles the run.
fn program() -> Value {
    let agent = actor("agent", "worker");
    json!({
        "types": types(),
        "actors": [agent],
        "routes": [],
        "messages": [initial(&agent["input"], "go")],
        "kills": [],
        "nodes": [{"path": ["agent"], "members": ["agent"]}],
        "result": boundary(json!([{"port": agent["outputs"][0], "steps": []}])),
    })
}

fn out(wire: &str, value: &str) -> Value {
    json!({"kind": wire, "value": value})
}

fn emit(firing_id: &str, outputs: Vec<Value>) -> Vec<Done> {
    vec![Done {
        firing_id: Some(firing_id.to_owned()),
        status: Some(Status::Ok),
        outputs: outputs.into_iter().map(Output::new).collect(),
    }]
}

struct Harness {
    kernel: Kernel<'static, FakeRuns>,
    world: World,
    files: Files,
    emitted: Vec<Map<String, Value>>,
}

fn harness() -> Harness {
    let world = World::default();
    let files = Files::default();
    let now = Rc::new(RefCell::new(1000_i64));
    let clock: Clock = {
        let now = now.clone();
        Rc::new(move || {
            *now.borrow_mut() += 1;
            *now.borrow()
        })
    };
    let kernel = Kernel::new(
        registry(),
        FakeRuns(world.clone()),
        clock,
        Some(Persistence {
            sink: Box::new(files.clone()),
            sessions_root: Some("/sessions".into()),
        }),
    );
    Harness {
        kernel,
        world,
        files,
        emitted: Vec::new(),
    }
}

impl Harness {
    fn begin(&mut self, run_id: &str, session_id: &str) -> BeginRunOutcome {
        self.kernel.begin_run(RunMeta {
            run_id: run_id.into(),
            run_name: Some(run_id.into()),
            session_id: Some(session_id.into()),
            ..RunMeta::default()
        })
    }

    fn launch(&mut self, run_id: &str, session_id: &str, program: &Value) -> Vec<Value> {
        let begun = self.begin(run_id, session_id);
        assert!(begun.ok, "{run_id} begins: {:?}", begun.error);
        let started = self
            .kernel
            .start_bound_program(run_id, program, &[], None)
            .unwrap();
        assert!(started.ok, "{run_id} starts: {:?}", started.error);
        self.drain()
    }

    fn drain(&mut self) -> Vec<Value> {
        let drained = self.kernel.drain_emits().unwrap();
        self.emitted.extend(drained.iter().cloned());
        drained.into_iter().map(Value::Object).collect()
    }
}

fn by_kind<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["kind"] == kind)
        .collect()
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["kind"].as_str().unwrap_or_default())
        .collect()
}

/// `worker` answers its firing with `w.Out` carrying "done:<input>".
fn answering(world: &World) {
    world.behave("worker", |_, _, firing_id, fire| {
        let input = fire.observed_value()["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        emit(firing_id, vec![out("w.Out", &format!("done:{input}"))])
    });
}

/// `asker` opens a capability request whose reply becomes its `w.Out`.
fn asking(world: &World) {
    world.behave("asker", |state, id, firing_id, _| {
        state.request(id, firing_id, "w.Out");
        Vec::new()
    });
}

// ---- lifecycle events and settlement ----------------------------------------

#[test]
fn a_run_stamps_every_lifecycle_event_and_settles_with_its_persisted_output() {
    let mut h = harness();
    answering(&h.world);
    let events = h.launch("run-A", "s1", &program());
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
            "mag.arrival",
            "mag.run_complete",
            "mag.actor_idle",
        ]
    );
    let mut last_at = 0;
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["run_id"], "run-A", "every event carries run_id");
        assert_eq!(event["observation_seq"], index as u64 + 1);
        let at = event["at_ms"].as_i64().unwrap();
        assert!(at > last_at, "stamped from the clock");
        last_at = at;
    }
    assert_eq!(
        events[0]["scope"], "r1",
        "run_started carries the scope token"
    );
    assert_eq!(events[0]["run_name"], "run-A");
    assert_eq!(events[1]["nodes"][0]["path"][0], "agent");
    assert_eq!(events[2]["spec"]["factory"], "worker");
    assert_eq!(events[3]["spawned"], json!(["agent"]));
    assert_eq!(events[3]["killed"], json!({}), "an empty Lua list");

    let complete = events[9].as_object().unwrap();
    let path = "/sessions/s1/mag/runs/run-A/@arrival-1.output";
    assert_eq!(complete["from"], "agent");
    assert_eq!(complete["persisted"], true);
    assert_eq!(complete["output_path"], path);
    assert_eq!(complete["result"]["value"], "done:go");
    assert_eq!(complete["result"]["kind"], "out");
    assert_eq!(h.files.read(path)["value"], "done:go");

    let taken = h.kernel.take_run_complete("run-A").unwrap();
    assert_eq!(taken.output_path.as_deref(), Some(path));
    assert!(taken.persisted);
    assert_eq!(taken.result.unwrap()["arrival_id"], "arrival:1");
    assert!(
        h.kernel.take_run_complete("run-A").is_none(),
        "the completion is taken once"
    );
    let evidence = h.kernel.output_evidence("run-A");
    assert_eq!(evidence.output_path.as_deref(), Some(path));
    assert!(h.world.calls().contains(&"run-A:flush".to_owned()));
}

#[test]
fn a_second_terminal_value_is_reported_and_ignored() {
    let mut h = harness();
    h.world.behave("worker", |_, _, firing_id, _| {
        emit(
            firing_id,
            vec![out("w.Out", "first"), out("w.Out", "second")],
        )
    });
    let events = h.launch("run-A", "s1", &program());
    let ignored = by_kind(&events, "mag.terminal_settlement_ignored");
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0]["from"], "agent");
    assert_eq!(ignored[0]["accepted_from"], "agent");
    assert_eq!(ignored[0]["reason"], "already_settled");
    let complete = by_kind(&events, "mag.run_complete");
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0]["result"]["value"], "first");
}

#[test]
fn an_unrouted_failure_fails_the_run_once_and_stops_later_outputs() {
    let mut h = harness();
    h.world.behave("worker", |_, _, firing_id, _| {
        vec![
            Done {
                firing_id: Some(firing_id.to_owned()),
                status: Some(Status::Failed {
                    failure: Some("w.Fail".into()),
                    value: Some(json!({"error": "boom"})),
                }),
                outputs: Vec::new(),
            },
            Done {
                firing_id: None,
                status: None,
                outputs: vec![Output::new(out("w.Out", "late"))],
            },
        ]
    });
    let events = h.launch("run-A", "s1", &program());
    let failed = by_kind(&events, "mag.run_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["error"], "boom");
    assert_eq!(failed[0]["run_id"], "run-A");
    assert!(failed[0]["observation_seq"].is_u64());
    assert!(
        by_kind(&events, "mag.run_complete").is_empty(),
        "an output after the failure is not observed"
    );
    assert_eq!(h.kernel.take_run_failed("run-A").as_deref(), Some("boom"));
    assert_eq!(h.kernel.take_run_failed("run-A"), None, "taken once");
}

#[test]
fn a_reshaped_terminal_value_is_published_from_mag_result_before_completion() {
    let mut h = harness();
    answering(&h.world);
    let string = string_type();
    let wrapped = json!({"kind": "adt", "name": "fixture.Wrapped", "arguments": [],
        "constructors": [{"name": "Wrapped", "payload": string}]});
    let mut program = program();
    let leaf = program["actors"][0]["outputs"][0].clone();
    program["types"][semantic::id(&wrapped).unwrap()] = wrapped.clone();
    program["result"] = json!({"from": {"type": wrapped, "type_id": semantic::id(&wrapped).unwrap(),
        "leaves": [{"port": leaf, "steps": [{"constructor": "Pack",
            "value": {"owner": wrapped, "constructor": "Wrapped", "payload": string}}]}],
        "through": []}});
    let events = h.launch("run-W", "s1", &program);
    let arrivals = by_kind(&events, "mag.arrival");
    let complete = by_kind(&events, "mag.run_complete")[0];
    let (source, terminal) = (arrivals[1], arrivals[2]);
    assert_eq!(source["from"], "agent");
    assert_eq!(terminal["from"], "mag.result");
    assert!(source["observation_seq"].as_u64() < terminal["observation_seq"].as_u64());
    assert!(terminal["observation_seq"].as_u64() < complete["observation_seq"].as_u64());
    assert_eq!(complete["from"], "mag.result");
    let live = h.kernel.take_run_complete("run-W").unwrap();
    let result = live.result.unwrap();
    assert_eq!(result["arrival_id"], terminal["arrival_id"]);
    assert_eq!(result["value"]["constructor"], "Wrapped");
    assert_eq!(result["value"]["value"], "done:go");
    let path = live.output_path.unwrap();
    assert_eq!(complete["output_path"], path);
    assert_eq!(h.files.read(&path)["value"]["value"], "done:go");
    assert_eq!(
        h.files
            .read("/sessions/s1/mag/runs/run-W/@arrival-1.output")["value"],
        "done:go",
        "the source output keeps its own artifact"
    );
}

#[test]
fn an_actor_free_result_settles_at_start() {
    let mut h = harness();
    let unit = json!({"kind": "primitive", "name": "Unit"});
    let program = json!({
        "types": {semantic::id(&unit).unwrap(): unit},
        "actors": [], "routes": [], "messages": [], "kills": [],
        "result": {"from": {"type": unit, "type_id": semantic::id(&unit).unwrap(),
            "leaves": [], "through": [{"steps": []}]}},
    });
    let events = h.launch("run-U", "s1", &program);
    let complete = by_kind(&events, "mag.run_complete");
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0]["from"], "mag.result");
    assert_eq!(by_kind(&events, "mag.arrival")[0]["from"], "mag.result");
    assert!(h.kernel.take_run_complete("run-U").is_some());
}

// ---- multi_run_test.lua -----------------------------------------------------

#[test]
fn concurrent_runs_stay_isolated_and_replies_resolve_to_their_run() {
    let mut h = harness();
    asking(&h.world);
    let mut asker = program();
    asker["actors"][0]["factory"] = json!("asker");
    let a_wire = h.launch("run-A", "s1", &asker);
    let a_invoke = by_kind(&a_wire, "tool.invoke")[0].clone();
    assert_eq!(a_invoke["id"], "r1/cap-1", "run-A's ids carry its scope");
    assert_eq!(a_invoke["run_id"], "run-A");
    assert!(
        a_invoke.get("observation_seq").is_none(),
        "bus envelopes are not stamped"
    );

    let b_wire = h.launch("run-B", "s1", &asker);
    let b_invoke = by_kind(&b_wire, "tool.invoke")[0].clone();
    assert_eq!(b_invoke["id"], "r2/cap-1");
    assert_eq!(by_kind(&b_wire, "mag.run_started")[0]["observation_seq"], 1);
    assert_eq!(
        by_kind(&b_wire, "mag.actor_killed").len(),
        0,
        "run-B start kills nothing"
    );
    assert_eq!(h.kernel.state_of("run-A", "agent"), Lifecycle::Alive);
    assert_eq!(h.kernel.state_of("run-B", "agent"), Lifecycle::Alive);

    let owner = h
        .kernel
        .bus_response("r2/cap-1", Some(&json!("answer-B")), None, None)
        .unwrap();
    assert_eq!(owner.as_deref(), Some("run-B"));
    let b_done = h.drain();
    let complete = by_kind(&b_done, "mag.run_complete");
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0]["run_id"], "run-B");
    assert_eq!(
        h.kernel.take_run_complete("run-B").unwrap().result.unwrap()["value"],
        "answer-B"
    );
    assert!(h.kernel.take_run_complete("run-A").is_none());

    assert!(h.kernel.end_run("run-B", TeardownReason::RunComplete));
    let teardown = h.drain();
    let killed = by_kind(&teardown, "mag.actor_killed");
    assert_eq!(killed.len(), 1);
    assert_eq!(killed[0]["run_id"], "run-B");
    assert_eq!(killed[0]["reason"], "run_complete");
    assert_eq!(
        by_kind(&teardown, "mag.modification_applied")[0]["spawned"],
        json!({})
    );
    assert_eq!(h.kernel.run_ids(), ["run-A"]);
    assert!(h.world.calls().contains(&"run-B:close".to_owned()));
    assert_eq!(h.kernel.state_of("run-A", "agent"), Lifecycle::Alive);

    let c_wire = h.launch("run-C", "s1", &asker);
    assert_eq!(by_kind(&c_wire, "tool.invoke")[0]["id"], "r3/cap-1");
    let applied = h
        .kernel
        .apply(
            "run-A",
            &json!({"types": types(), "actors": [], "messages": [],
            "nodes": [], "kills": ["agent"]}),
        )
        .unwrap();
    assert!(applied.ok, "{:?}", applied.error);
    let kill = h.drain();
    let killed = by_kind(&kill, "mag.actor_killed");
    assert_eq!(killed.len(), 1);
    assert_eq!(killed[0]["run_id"], "run-A");
    assert_eq!(killed[0]["reason"], "modification");
    assert!(h.world.calls().contains(&"run-A:kill:agent".to_owned()));
    assert_eq!(h.kernel.state_of("run-C", "agent"), Lifecycle::Alive);
    assert_eq!(h.kernel.state_of("run-A", "agent"), Lifecycle::Dead);
    assert_eq!(
        h.kernel
            .bus_response("r1/cap-1", Some(&json!("too-late")), None, None)
            .unwrap(),
        None,
        "a killed actor's late reply resolves nowhere"
    );
    assert_eq!(
        h.kernel
            .bus_response("r3/cap-1", Some(&json!("answer-C")), None, None)
            .unwrap()
            .as_deref(),
        Some("run-C")
    );
    assert!(h.kernel.take_run_complete("run-C").is_some());
    h.drain();
    h.kernel.end_run("run-C", TeardownReason::RunComplete);
    h.kernel.end_run("run-A", TeardownReason::Killed);
    let teardown = h.drain();
    let reasons: HashMap<&str, &str> = by_kind(&teardown, "mag.actor_killed")
        .iter()
        .map(|event| {
            (
                event["run_id"].as_str().unwrap(),
                event["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(reasons.get("run-C"), Some(&"run_complete"));
    assert_eq!(
        reasons.get("run-A"),
        None,
        "a dead actor is not killed again"
    );
    assert!(
        !h.kernel.end_run("run-A", TeardownReason::Killed),
        "already ended"
    );
}

#[test]
fn a_new_session_reaps_stale_runs_and_a_live_run_id_is_refused() {
    let mut h = harness();
    asking(&h.world);
    let mut asker = program();
    asker["actors"][0]["factory"] = json!("asker");
    h.launch("run-E", "s1", &asker);
    let begun = h.begin("run-F", "s2");
    assert!(begun.ok);
    assert_eq!(begun.reaped, ["run-E"]);
    let reap = h.drain();
    let killed = by_kind(&reap, "mag.actor_killed");
    assert_eq!(killed.len(), 1);
    assert_eq!(killed[0]["run_id"], "run-E");
    assert_eq!(killed[0]["reason"], "reaped");
    assert!(h.world.calls().contains(&"run-E:kill:agent".to_owned()));
    assert_eq!(by_kind(&reap, "mag.run_started")[0]["scope"], "r2");

    let sibling = h.begin("run-G", "s2");
    assert!(sibling.ok);
    assert!(
        sibling.reaped.is_empty(),
        "a same-session begin reaps nothing"
    );
    assert_eq!(h.kernel.run_ids(), ["run-F", "run-G"]);

    let duplicate = h.begin("run-F", "s2");
    assert!(!duplicate.ok);
    assert_eq!(
        duplicate.error.as_deref(),
        Some("run 'run-F' is already live")
    );
    let missing = h.begin("", "s2");
    assert_eq!(
        missing.error.as_deref(),
        Some("begin_run requires a string run_id")
    );
}

#[test]
fn logical_hierarchy_precedes_spawns_and_invalid_paths_reject_without_publishing() {
    let mut h = harness();
    answering(&h.world);
    h.launch("run-A", "s1", &program());
    let duplicate = h
        .kernel
        .apply(
            "run-A",
            &json!({"types": types(), "actors": [], "messages": [],
            "kills": [], "nodes": [{"path": ["agent"], "members": []}]}),
        )
        .unwrap();
    assert!(!duplicate.ok);
    assert_eq!(
        duplicate.error.as_deref(),
        Some("duplicate logical node path agent")
    );
    let wire = h.drain();
    assert!(by_kind(&wire, "mag.nodes_declared").is_empty());
    let rejected = by_kind(&wire, "mag.modification_rejected");
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["error"], "duplicate logical node path agent");
}

#[test]
fn logical_node_validation_matches_the_lua_messages() {
    let paths = HashSet::from([apply::logical_path_key(&[json!("root")])]);
    let owners = HashMap::from([("owned".to_owned(), vec![json!("root")])]);
    let check = |modification: Value| validate_logical_nodes(&paths, &owners, &modification).err();
    let actor = |id: &str| json!({"id": id});
    assert_eq!(
        check(json!({"actors": [actor("a")]})),
        None,
        "no nodes, no check"
    );
    assert_eq!(
        check(json!({"nodes": "x"})).as_deref(),
        Some("nodes must be a list")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": [], "members": []}]})).as_deref(),
        Some("nodes[1] needs a non-empty path and members list")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": ["x", ""], "members": []}]})).as_deref(),
        Some("nodes[1].path[2] must be a non-empty string")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": ["root"], "members": []}]})).as_deref(),
        Some("duplicate logical node path root")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": ["x"], "members": [1]}]})).as_deref(),
        Some("nodes[1].members[1] must be a non-empty string")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": ["x"], "members": ["owned"]}]})).as_deref(),
        Some("actor \"owned\" already belongs to logical node root")
    );
    assert_eq!(
        check(json!({"nodes": [{"path": ["x"], "members": ["ghost"]}]})).as_deref(),
        Some("logical node x references unknown actor \"ghost\"")
    );
    assert_eq!(
        check(json!({"actors": [actor("a")], "nodes": [
            {"path": ["x"], "members": ["a"]}, {"path": ["y"], "members": ["a"]}]}))
        .as_deref(),
        Some("actor \"a\" belongs to more than one logical node")
    );
    assert_eq!(
        check(json!({"actors": [actor("a")], "nodes": []})).as_deref(),
        Some("actor \"a\" has no logical node")
    );
    assert_eq!(
        check(json!({"actors": [actor("a")], "nodes": [{"path": ["p", "q"], "members": ["a"]}]}))
            .as_deref(),
        Some("logical node parent is missing for p/q")
    );
    assert_eq!(
        check(
            json!({"actors": [actor("a")], "nodes": [{"path": ["root", "q"], "members": ["a"]}]})
        ),
        None,
        "an existing parent counts"
    );
}

// ---- observability_test.lua, the observer half --------------------------------

#[test]
fn every_apply_is_classified_as_applied_rejected_or_noop() {
    let mut h = harness();
    answering(&h.world);
    h.launch("run-A", "s1", &program());
    let delta = |fields: Value| {
        let mut delta = json!({"types": types(), "messages": []});
        for (key, value) in fields.as_object().unwrap() {
            delta[key] = value.clone();
        }
        delta
    };
    let spawn = delta(json!({"actors": [actor("b", "worker")]}));
    assert!(h.kernel.apply("run-A", &spawn).unwrap().ok);
    assert!(
        h.kernel.apply("run-A", &spawn).unwrap().ok,
        "a duplicate spawn is a no-op"
    );
    assert!(
        h.kernel
            .apply("run-A", &delta(json!({"kills": ["b"]})))
            .unwrap()
            .ok
    );
    let unknown = h
        .kernel
        .apply("run-A", &delta(json!({"kills": [3]})))
        .unwrap();
    assert!(!unknown.ok);
    assert!(
        h.kernel
            .apply("run-A", &delta(json!({"kills": ["b"]})))
            .unwrap()
            .ok
    );
    let events = h.drain();
    let outcomes: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("mag.modification_"))
        })
        .collect();
    let classified: Vec<&str> = outcomes
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        classified,
        [
            "mag.modification_applied",
            "mag.modification_noop",
            "mag.modification_applied",
            "mag.modification_rejected",
            "mag.modification_noop",
        ]
    );
    assert_eq!(outcomes[0]["spawned"], json!(["b"]));
    assert_eq!(outcomes[1]["noops"][0]["flavor"], "duplicate-alive");
    assert_eq!(outcomes[2]["killed"], json!(["b"]));
    assert_eq!(outcomes[3]["error"], "kills[1] is not an id string");
    assert_eq!(outcomes[4]["noops"][0]["flavor"], "already-dead");
    let killed = by_kind(&events, "mag.actor_killed");
    assert_eq!(killed.len(), 1);
    assert_eq!(killed[0]["id"], "b");
    assert_eq!(killed[0]["reason"], "modification");
}

#[test]
fn deltas_must_be_typed_and_leave_the_boundary_and_host_ports_alone() {
    let mut h = harness();
    answering(&h.world);
    h.launch("run-A", "s1", &program());
    let error = |kernel: &mut Kernel<'static, FakeRuns>, delta: Value| {
        kernel.apply("run-A", &delta).unwrap().error
    };
    assert_eq!(
        error(&mut h.kernel, json!([])).as_deref(),
        Some("a typed run requires a delta object")
    );
    assert_eq!(
        error(&mut h.kernel, json!({"types": types(), "result": {}})).as_deref(),
        Some("a delta cannot define or replace the result boundary")
    );
    assert_eq!(
        error(&mut h.kernel, json!({"actors": []})).as_deref(),
        Some("a typed run requires delta semantic declarations")
    );
    assert!(error(
        &mut h.kernel,
        json!({"types": {"sha256:wrong": string_type()}})
    )
    .unwrap()
    .starts_with("delta semantic declarations are invalid: "));
    let input = actor("agent", "worker")["input"].clone();
    assert_eq!(
        error(
            &mut h.kernel,
            json!({"types": {}, "messages": [initial(&input, "x")]})
        )
        .as_deref(),
        Some("message requires delta semantic declarations")
    );
    let mut port = actor("p", "host-port");
    port["factory"] = json!("nefor.factory.host-port");
    assert_eq!(
        error(&mut h.kernel, json!({"types": types(), "actors": [port]})).as_deref(),
        Some("host ports must be declared in the initial program and cannot be replaced")
    );
    assert_eq!(
        h.kernel
            .apply("ghost", &json!({}))
            .unwrap()
            .error
            .as_deref(),
        Some("unknown run 'ghost' (not begun, or already ended)")
    );
}

// ---- operations -------------------------------------------------------------

/// An operation on `agent`'s `w.Mid`: each value spawns a `grown` actor named
/// by it, under a logical node of that name, and feeds it the value.
fn grow_operation() -> Value {
    let string = string_type();
    let string_id = semantic::id(&string).unwrap();
    let local = json!({"constructor": "LocalActorRef", "value": {"slot": "w"}});
    let local_port =
        |wire: &str| json!({"endpoint": local, "wire": wire, "type": string, "type_id": string_id});
    json!({
        "id": "grow",
        "on": port("agent", "w.Mid", &string),
        "captures": {},
        "expressions": [{"constructor": "Trigger", "value": {"id": "t", "result_type": string_id}}],
        "template": {
            "types": types(),
            "actors": [{"slot": "w", "id": "t", "factory": "grown", "type_arguments": [],
                "params": {}, "input": local_port("w.In"), "outputs": [local_port("w.Out")],
                "parameter_bindings": []}],
            "routes": [],
            "messages": [{"to": local_port("w.In"), "transforms": [], "semantic_type": string,
                "semantic_type_id": string_id,
                "content": {"constructor": "Expression", "value": "t"}}],
            "nodes": [{"path": [{"constructor": "BoundPathSegment", "value": {"value": "t"}}],
                "members": [{"slot": "w"}]}],
            "actor_reference_relocations": [],
        },
    })
}

fn growing(world: &World, mids: &'static [&'static str]) {
    world.behave("worker", move |_, _, firing_id, _| {
        let mut outputs: Vec<Value> = mids.iter().map(|mid| out("w.Mid", mid)).collect();
        outputs.push(out("w.Out", "final"));
        emit(firing_id, outputs)
    });
    world.behave("grown", |_, _, firing_id, _| {
        emit(firing_id, vec![out("w.Out", "grown")])
    });
}

#[test]
fn an_operation_applies_its_delta_before_the_waiting_completion_publishes() {
    let mut h = harness();
    growing(&h.world, &["child"]);
    h.begin("run-O", "s1");
    let started = h
        .kernel
        .start_bound_program("run-O", &program(), &[grow_operation()], None)
        .unwrap();
    assert!(started.ok, "{:?}", started.error);
    let events = h.drain();
    let spawned = by_kind(&events, "mag.actor_spawned");
    assert_eq!(spawned.len(), 2);
    assert_eq!(spawned[1]["id"], "child");
    assert_eq!(spawned[1]["spec"]["factory"], "grown");
    let complete = by_kind(&events, "mag.run_complete");
    assert_eq!(complete.len(), 1);
    assert!(
        spawned[1]["observation_seq"].as_u64() < complete[0]["observation_seq"].as_u64(),
        "the completion waited for the operation queue"
    );
    assert!(h.world.calls().contains(&"run-O:fire:child".to_owned()));
    assert_eq!(h.kernel.state_of("run-O", "child"), Lifecycle::Alive);
}

#[test]
fn a_rejected_operation_delta_fails_the_run_and_withdraws_the_completion() {
    let mut h = harness();
    growing(&h.world, &["same", "same"]);
    h.begin("run-O", "s1");
    let started = h
        .kernel
        .start_bound_program("run-O", &program(), &[grow_operation()], None)
        .unwrap();
    assert!(started.ok, "{:?}", started.error);
    let events = h.drain();
    assert!(by_kind(&events, "mag.run_complete").is_empty());
    assert!(h.kernel.take_run_complete("run-O").is_none());
    assert_eq!(
        h.kernel.take_run_failed("run-O").as_deref(),
        Some("operation \"grow\" delta rejected: duplicate logical node path same")
    );
}

// ---- host ports -------------------------------------------------------------

fn packet_type() -> Value {
    json!({"kind": "product", "items": [{"kind": "primitive", "name": "Int"}, string_type()]})
}

fn host_port(id: &str, name: &str, direction: &str) -> Value {
    let packet = packet_type();
    json!({"id": id, "factory": "host-port", "type_arguments": [],
        "params": {"name": name, "direction": direction},
        "input": port(id, "nefor.graph.Value", &packet),
        "outputs": [port(id, "nefor.graph.Value", &packet)]})
}

/// `ask` feeds `tell`; `agent` still settles the run.
fn host_program() -> Value {
    let mut program = program();
    let ask = host_port("ask", "question", "input");
    let tell = host_port("tell", "answer", "outcome");
    program["actors"] = json!([program["actors"][0], ask, tell]);
    program["types"][semantic::id(&packet_type()).unwrap()] = packet_type();
    program["routes"] = json!([{"id": "ask-tell", "from": ask["outputs"][0],
        "to": tell["input"], "transforms": []}]);
    program["nodes"] = json!([{"path": ["agent"], "members": ["agent"]},
        {"path": ["ports"], "members": ["ask", "tell"]}]);
    program
}

fn passing(world: &World) {
    world.behave("host-port", |_, _, firing_id, fire| {
        let value = fire.observed_value()["value"].clone();
        emit(
            firing_id,
            vec![json!({"kind": "nefor.graph.Value", "value": value})],
        )
    });
}

#[test]
fn host_packets_enter_in_occurrence_order_and_outcomes_reach_the_bus() {
    let mut h = harness();
    passing(&h.world);
    h.begin("run-H", "s1");
    let started = h
        .kernel
        .start_bound_program("run-H", &host_program(), &[], Some("bind-1"))
        .unwrap();
    assert!(started.ok, "{:?}", started.error);
    h.drain();
    let admit =
        |kernel: &mut Kernel<'static, FakeRuns>, session: &str, binding: &str, packet: Value| {
            kernel
                .host_input("run-H", session, binding, "question", &packet)
                .unwrap()
                .error
        };
    assert_eq!(
        admit(
            &mut h.kernel,
            "s1",
            "bind-1",
            json!({"occurrence": 2, "value": "x"})
        )
        .as_deref(),
        Some("stale host occurrence")
    );
    assert_eq!(
        admit(
            &mut h.kernel,
            "s2",
            "bind-1",
            json!({"occurrence": 1, "value": "x"})
        )
        .as_deref(),
        Some("stale host binding")
    );
    assert_eq!(
        admit(
            &mut h.kernel,
            "s1",
            "bind-1",
            json!({"occurrence": 1, "value": 5})
        )
        .as_deref(),
        Some("invalid host input value")
    );
    assert_eq!(
        admit(
            &mut h.kernel,
            "s1",
            "bind-1",
            json!({"occurrence": 1, "value": "hello"})
        ),
        None
    );
    let events = h.drain();
    let outcomes = by_kind(&events, "mag.host.outcome");
    assert_eq!(outcomes.len(), 1);
    let outcome = outcomes[0];
    assert_eq!(outcome["port"], "answer");
    assert_eq!(
        outcome["packet"],
        json!({"occurrence": 1, "value": "hello"})
    );
    assert_eq!(outcome["session_id"], "s1");
    assert_eq!(outcome["host_binding"], "bind-1");
    assert_eq!(outcome["run_id"], "run-H");
    assert!(
        outcome.get("observation_seq").is_none(),
        "outcomes ride the bus"
    );
}

#[test]
fn an_outcome_for_an_unadmitted_occurrence_fails_the_run() {
    let mut h = harness();
    h.world.behave("host-port", |_, _, firing_id, _| {
        emit(
            firing_id,
            vec![json!({"kind": "nefor.graph.Value", "value": [9, "ahead"]})],
        )
    });
    h.begin("run-H", "s1");
    h.kernel
        .start_bound_program("run-H", &host_program(), &[], Some("bind-1"))
        .unwrap();
    h.kernel
        .host_input(
            "run-H",
            "s1",
            "bind-1",
            "question",
            &json!({"occurrence": 1, "value": "x"}),
        )
        .unwrap();
    assert_eq!(
        h.kernel.take_run_failed("run-H").as_deref(),
        Some("host outcome refers to an unadmitted occurrence")
    );
}

#[test]
fn programs_with_host_ports_need_a_binding() {
    let h = harness();
    let unbound = h.kernel.preflight_execute(&host_program(), &[], None);
    assert_eq!(
        unbound.error.as_deref(),
        Some("host ports and a non-empty host_binding must be supplied together")
    );
    assert!(
        h.kernel.preflight_program(&host_program(), &[]).ok,
        "preflight ignores binding"
    );
    assert!(
        h.kernel
            .preflight_execute(&host_program(), &[], Some("b"))
            .ok
    );
    let mut orphan = program();
    orphan["nodes"] = json!([]);
    assert_eq!(
        h.kernel.preflight_program(&orphan, &[]).error.as_deref(),
        Some("actor \"agent\" has no logical node")
    );
    let mut misrouted = program();
    misrouted["routes"] = json!([{"id": "r", "from": misrouted["actors"][0]["outputs"][0],
        "to": port("ghost", "w.In", &string_type()), "transforms": []}]);
    assert!(h.kernel.preflight_program(&misrouted, &[]).error.is_some());
}

// ---- host-mediated paths ------------------------------------------------------

#[test]
fn an_admitted_deferred_reply_enters_its_input_node_and_is_receipted() {
    let mut h = harness();
    h.world.behave("worker", |state, id, firing_id, fire| {
        if fire.observed_value()["value"] == "go" {
            state.deferred.insert("reply-1".into(), id.to_owned());
            return Vec::new();
        }
        emit(firing_id, vec![out("w.Out", "admitted")])
    });
    h.launch("run-D", "s1", &program());
    let reply = Map::from_iter([
        ("id".to_owned(), json!("reply-1")),
        ("disposition".to_owned(), json!("deliver")),
        ("value".to_owned(), json!("late value")),
    ]);
    assert_eq!(
        h.kernel.bus_deferred_reply(&reply).unwrap().as_deref(),
        Some("run-D")
    );
    let events = h.drain();
    let receipt = by_kind(&events, "mag.deferred_reply_received")[0];
    assert_eq!(receipt["id"], "reply-1");
    assert_eq!(receipt["accepted"], true);
    assert_eq!(receipt["run_id"], "run-D");
    assert_eq!(by_kind(&events, "mag.run_complete").len(), 1);
    assert_eq!(
        by_kind(&events, "mag.arrival")[0]["value"]["value"],
        "late value"
    );

    assert_eq!(h.kernel.bus_deferred_reply(&reply).unwrap(), None);
    let unclaimed = h.drain();
    let receipt = by_kind(&unclaimed, "mag.deferred_reply_received")[0];
    assert_eq!(receipt["accepted"], false);
    assert!(receipt.get("run_id").is_none());
}

#[test]
fn resume_fires_the_actor_without_an_arrival() {
    let mut h = harness();
    asking(&h.world);
    let mut asker = program();
    asker["actors"][0]["factory"] = json!("asker");
    h.launch("run-R", "s1", &asker);
    assert!(h
        .kernel
        .resume_actor("run-R", "agent", &json!({"owner": "done"}))
        .unwrap());
    let events = h.drain();
    let firing = by_kind(&events, "mag.firing")[0];
    assert_eq!(firing["id"], "agent");
    assert_eq!(firing["arrivals"], json!({}));
    assert!(firing.get("port").is_none() && firing.get("shape").is_none());
    assert!(h
        .world
        .calls()
        .contains(&r#"run-R:resume:agent:{"owner":"done"}"#.to_owned()));
    assert!(!h
        .kernel
        .resume_actor("run-R", "ghost", &json!(null))
        .unwrap());
    assert!(!h
        .kernel
        .resume_actor("ghost", "agent", &json!(null))
        .unwrap());
}

#[test]
fn an_interrupt_settles_open_requests_and_is_marked() {
    let mut h = harness();
    asking(&h.world);
    let mut asker = program();
    asker["actors"][0]["factory"] = json!("asker");
    h.launch("run-I", "s1", &asker);
    assert_eq!(h.kernel.interrupt_run("run-I", "stop").unwrap(), 1);
    let events = h.drain();
    assert_eq!(by_kind(&events, "tool.cancel")[0]["id"], "r1/cap-1");
    assert_eq!(by_kind(&events, "mag.run_failed")[0]["error"], "stop");
    let marker = by_kind(&events, "mag.run_interrupted")[0];
    assert_eq!(marker["interrupted"], 1);
    assert_eq!(marker["run_id"], "run-I");
    assert_eq!(h.kernel.interrupt_run("ghost", "stop").unwrap(), 0);
}

#[test]
fn host_facing_calls_find_their_run() {
    let mut h = harness();
    asking(&h.world);
    let mut asker = program();
    asker["actors"][0]["factory"] = json!("asker");
    h.launch("run-A", "s1", &asker);
    let prepared = h
        .kernel
        .record_prepared_write("r1/cap-1", &json!("x"))
        .unwrap()
        .unwrap();
    assert_eq!(prepared["run_id"], "run-A");
    assert!(prepared["observation_seq"].is_u64());
    assert!(
        h.drain().is_empty(),
        "the stamped event is returned, not emitted"
    );
    assert!(h
        .kernel
        .record_prepared_write("nobody", &json!("x"))
        .unwrap()
        .is_none());

    assert_eq!(
        h.kernel
            .bus_observation("r1/cap-1", "op", "b", &json!(1))
            .unwrap()
            .as_deref(),
        Some("run-A")
    );
    assert!(h
        .kernel
        .steer_run("run-A", "agent", &json!("left"))
        .unwrap());
    assert!(!h
        .kernel
        .steer_run("ghost", "agent", &json!("left"))
        .unwrap());

    let claim = Map::from_iter([("run_id".to_owned(), json!("run-A"))]);
    assert_eq!(
        h.kernel
            .canonical_event("conversation-manager", &claim)
            .unwrap(),
        ["run-A"]
    );
    let boundary = Map::from_iter([("kind".to_owned(), json!("sessions.session_start"))]);
    assert!(h
        .kernel
        .canonical_event("sessions", &boundary)
        .unwrap()
        .is_empty());
    assert!(h.world.calls().contains(&"boundary:sessions:1".to_owned()));

    assert!(h.kernel.fail_output("run-A"));
    assert!(h.kernel.output_failed("run-A"));
    assert!(!h.kernel.output_failed("ghost"));
}

#[test]
fn a_construct_failure_fails_the_run() {
    let mut h = harness();
    let mut broken = program();
    broken["actors"][0]["factory"] = json!("broken");
    let events = h.launch("run-B", "s1", &broken);
    let failed = by_kind(&events, "mag.run_failed")[0];
    assert_eq!(failed["failure"], "construct");
    assert!(h
        .kernel
        .take_run_failed("run-B")
        .unwrap()
        .contains("no constructor"));
}

#[test]
fn every_applied_modification_reports_the_consumed_outputs() {
    let mut h = harness();
    answering(&h.world);
    let mut program = program();
    let tool = json!({"id": "tool", "factory": "run-tool", "type_arguments": [], "params": {},
        "input": port("tool", "w.In", &string_type()),
        "outputs": [port("tool", "generic-tool.ToolHandle", &string_type())]});
    program["actors"].as_array_mut().unwrap().push(tool);
    program["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path": ["tool"], "members": ["tool"]}));
    h.launch("run-T", "s1", &program);
    let consumed = h.world.consumed.borrow().last().cloned().unwrap();
    assert!(!consumed.contains(&("tool".to_owned(), "generic-tool.ToolHandle".to_owned())));
    assert!(!consumed.is_empty());
}

// ---- feedback_persistence_predicate_test.lua ----------------------------------

fn named(name: &str) -> Value {
    json!({"name": name})
}

fn raw_port(id: &str, wire: &str, name: &str, hash: &str) -> Port {
    Port {
        actor: id.into(),
        wire: wire.into(),
        r#type: named(name),
        type_id: hash.into(),
    }
}

#[test]
fn stock_feedback_has_one_exclusive_model_destination() {
    let raw = raw_port(
        "executor",
        "generic-tool.ToolHandle",
        "nefor.wire.ToolHandle",
        "handle",
    );
    let target = raw_port(
        "model",
        "nefor.model.Input",
        "nefor.turn.ModelInput",
        "input",
    );
    let edge = |constructor: &str| Route {
        id: "edge".into(),
        from: raw.clone(),
        to: target.clone(),
        transforms: vec![
            Transform::EmptyNudgeRound {
                feedback: raw.r#type.clone(),
                round: named("nefor.turn.Round"),
            },
            Transform::Pack {
                owner: target.r#type.clone(),
                payload: named("nefor.turn.Round"),
                constructor: constructor.into(),
            },
        ],
    };
    let topology = |routes: Vec<Route>| {
        let mut topology = Topology::new();
        topology.install(&Preflight {
            routes,
            messages: Vec::new(),
            result: None,
        });
        topology
    };
    let mut inventory = Inventory::new(None);
    let spec = |id: &str, factory: &str, input: Option<&Port>| {
        let mut spec = json!({"id": id, "factory": factory, "type_arguments": []});
        if let Some(input) = input {
            spec["input"] = input.to_json();
        }
        spec
    };
    inventory
        .apply(
            &json!({"actors": [spec("executor", "nefor.factory.run-tool", None),
                spec("model", "nefor.factory.model-turn", Some(&target)),
                spec("host", "nefor.factory.host-outcome", Some(&target))]}),
            &HashMap::new(),
            &mut crate::graph::inventory::NoHooks,
            || {},
        )
        .unwrap();
    let destination = |topology: &Topology, operations: &[Value], type_id: &str| {
        stock_right_destination(topology, &inventory, operations, "executor", type_id)
    };
    let single = topology(vec![edge("Right")]);
    assert_eq!(
        destination(&single, &[], "handle").as_deref(),
        Some("model")
    );
    assert_eq!(
        destination(&topology(vec![edge("Right"), edge("Right")]), &[], "handle"),
        None
    );
    assert_eq!(
        destination(&single, &[json!({"on": raw.to_json()})], "handle"),
        None,
        "an operation observing the handle"
    );
    assert_eq!(destination(&single, &[], "other"), None);
    assert_eq!(
        destination(&topology(vec![edge("Left")]), &[], "handle"),
        None
    );
    assert_eq!(destination(&topology(Vec::new()), &[], "handle"), None);
    let mut to_host = edge("Right");
    to_host.to.actor = "host".into();
    assert_eq!(destination(&topology(vec![to_host]), &[], "handle"), None);
    let mut leaf = topology(vec![edge("Right")]);
    leaf.set_result(Some(crate::graph::topology::ResultBoundary {
        r#type: named("nefor.wire.ToolHandle"),
        type_id: "handle".into(),
        leaves: vec![crate::graph::topology::ResultLeaf {
            port: raw.clone(),
            steps: Vec::new(),
        }],
        through: Vec::new(),
    }));
    assert_eq!(
        destination(&leaf, &[], "handle"),
        None,
        "a result leaf observes it"
    );
    inventory
        .apply(
            &json!({"kills": ["model"]}),
            &HashMap::new(),
            &mut crate::graph::inventory::NoHooks,
            || {},
        )
        .unwrap();
    assert_eq!(
        stock_right_destination(&single, &inventory, &[], "executor", "handle"),
        None,
        "a dead receiver"
    );
}

#[test]
fn image_references_name_bound_occurrences_by_path() {
    let image = |occurrence: &str| json!({"type": "media", "media_type": "image/png", "occurrence": occurrence});
    let result = json!({"value": {"items": [image("o1"), {"data": 1}], "other": image("o2")},
        "inline": {"type": "media", "media_type": "image/png", "occurrence": "o1", "data": "x"}});
    assert_eq!(image_references(&result, &json!({})), None);
    let bindings = json!({"o1": {"capability_id": "cap", "tool_call_id": "call"}});
    assert_eq!(
        image_references(&result, &bindings),
        Some(json!([{"path": ["value", "items", 1], "occurrence": "o1",
            "capability_id": "cap", "tool_call_id": "call"}]))
    );
    // Object keys in sorted order, whatever order the result was built in.
    let result = json!({"zeta": image("o2"), "alpha": image("o1")});
    let bindings = json!({"o1": {"capability_id": "c1"}, "o2": {"capability_id": "c2"}});
    assert_eq!(
        image_references(&result, &bindings),
        Some(
            json!([{"path": ["alpha"], "occurrence": "o1", "capability_id": "c1"},
            {"path": ["zeta"], "occurrence": "o2", "capability_id": "c2"}])
        )
    );
}
