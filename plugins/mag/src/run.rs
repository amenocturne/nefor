//! One run of a program: its graph, the actors that live in it, and what they are
//! doing. Values move through it as in [`routing`].
//!
//! Each thing that happens is said as an event, with the run and its place in the
//! run's order. What is for a node, or for a host, is said without them.

mod routing;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

use crate::arrival::Payload;
use crate::graph::Graph;
use crate::host_ports::{is_host_port, HostPorts};
use crate::lines::Lines;
use crate::nodes::{NodeType, NodeTypes, Work};
use crate::operation::materialize;
use crate::program::{
    ActorSpec, InitialMessage, Modification, Operation, Port, Program, ResultBoundary,
};
use crate::structural::Structural;
use crate::tools::{text, Body};
use crate::transform::Assemblies;

/// Who a run is for, and as what. Nodes in the config get part of it with each firing.
#[derive(Debug)]
pub(crate) struct About {
    pub(crate) run_id: String,
    pub(crate) run_name: String,
    pub(crate) parent_run_id: Option<String>,
    pub(crate) session_id: String,
    pub(crate) conversation_id: String,
    pub(crate) principal: &'static str,
    pub(crate) model_snapshot: Option<Value>,
    /// Told apart from every other run of this process, in the ids that nodes put on the bus.
    pub(crate) scope: String,
}

impl About {
    fn context(&self) -> Value {
        let mut context = json!({
            "scope": self.scope,
            "session_id": self.session_id,
            "conversation_id": self.conversation_id,
            "principal": self.principal,
        });
        if let Some(snapshot) = &self.model_snapshot {
            context["model_snapshot"] = snapshot.clone();
        }
        context
    }
}

/// Something said to a node or a host.
#[derive(Serialize)]
struct Told<'a, T> {
    run_id: &'a str,
    #[serde(flatten)]
    message: T,
}

/// How a run ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    Completed(Value),
    Failed(String),
    Killed,
}

/// Why an actor was killed.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum KillReason {
    Modification,
    RunComplete,
    RunFailed,
    Killed,
}

#[derive(Debug)]
pub(crate) struct Run {
    about: About,
    context: Value,
    types: Arc<NodeTypes>,
    graph: Graph,
    /// Those that are alive.
    actors: BTreeMap<String, Actor>,
    result: Arc<ResultBoundary>,
    operations: Vec<Arc<Operation>>,
    triggered: VecDeque<Triggered>,
    host_ports: Option<HostPorts>,
    assemblies: Assemblies,
    end: End,
    counts: Counts,
    lines: Lines,
}

/// What has become of the run so far. The first value that gets to the result is
/// the run's; it waits while an operation could still fail.
#[derive(Debug, Default)]
struct End {
    settled_by: Option<String>,
    waiting: Option<routing::Settlement>,
    completed: Option<Value>,
    failed: Option<String>,
}

/// How many of each there have been: the next one's number comes of it.
#[derive(Debug, Default)]
struct Counts {
    events: u64,
    arrivals: u64,
    initial_messages: u64,
    firings: u64,
}

#[derive(Debug)]
struct Triggered {
    operation: Arc<Operation>,
    value: Value,
}

#[derive(Debug)]
struct Actor {
    spec: Arc<ActorSpec>,
    node: Arc<NodeType>,
    worker: Worker,
    /// Whether it has fired.
    ready: bool,
    /// The firings it has not answered, and since when it has had any.
    open_firings: Vec<String>,
    busy_since: Instant,
}

/// Who fires the actor, as in [`Work`].
#[derive(Debug)]
enum Worker {
    /// The kind of message the config takes its firings in.
    Config(String),
    Structural(Structural),
}

impl Run {
    pub(crate) fn start(
        about: About,
        program: &Program,
        host_ports: Option<HostPorts>,
        types: Arc<NodeTypes>,
    ) -> Self {
        let mut run = Self {
            context: about.context(),
            about,
            types,
            graph: Graph::default(),
            actors: BTreeMap::new(),
            result: program.result.clone(),
            operations: program.operations.clone(),
            triggered: VecDeque::new(),
            host_ports,
            assemblies: Assemblies::default(),
            end: End::default(),
            counts: Counts::default(),
            lines: Lines::default(),
        };
        run.say_started();
        run.change(&program.initial);
        run.settle_without_actors();
        run.finish_step();
        run
    }

    fn say_started(&mut self) {
        let about = &self.about;
        let mut started = json!({
            "run_name": about.run_name,
            "session_id": about.session_id,
            "scope": about.scope,
            "principal": about.principal,
        });
        if let Some(parent) = &about.parent_run_id {
            started["parent_run_id"] = json!(parent);
        }
        self.observe("mag.run_started", started);
    }

    pub(crate) fn take_lines(&mut self) -> Lines {
        std::mem::take(&mut self.lines)
    }

    /// How the run ended, once it has.
    pub(crate) fn take_outcome(&mut self) -> Option<Outcome> {
        let completed = self.end.completed.take().map(Outcome::Completed);
        completed.or_else(|| self.end.failed.take().map(Outcome::Failed))
    }

    /// Kills what still lives, and gives the last lines of the run.
    pub(crate) fn end(mut self, outcome: &Outcome) -> Lines {
        let reason = match outcome {
            Outcome::Completed(_) => KillReason::RunComplete,
            Outcome::Failed(_) => KillReason::RunFailed,
            Outcome::Killed => KillReason::Killed,
        };
        let alive: Vec<String> = self.actors.keys().cloned().collect();
        if !alive.is_empty() {
            self.kill(&alive, reason, Vec::new());
        }
        self.lines
    }

    /// Changes the graph as someone outside asks. The host ports and the result
    /// stay those the run was started with.
    pub(crate) fn apply(&mut self, change: &Modification) -> Result<(), String> {
        self.apply_checked(change)?;
        self.finish_step();
        Ok(())
    }

    fn apply_checked(&mut self, change: &Modification) -> Result<(), String> {
        let checked = if change.actors.iter().any(|actor| is_host_port(actor)) {
            Err("host ports must be declared in the initial program and cannot be replaced".into())
        } else {
            self.graph.check(&self.types, change)
        };
        match &checked {
            Ok(()) => self.change(change),
            Err(error) => self.observe(
                "mag.modification_rejected",
                json!({"modification": change, "error": error}),
            ),
        }
        checked
    }

    fn change(&mut self, change: &Modification) {
        self.graph.add(change);
        if !change.nodes.is_empty() {
            self.observe("mag.nodes_declared", json!({"nodes": change.nodes}));
        }
        let mut spawned = Vec::new();
        for spec in &change.actors {
            if self.spawn(spec) {
                spawned.push(spec.id.clone());
            }
        }
        self.kill(&change.kills, KillReason::Modification, spawned);
        for message in &change.messages {
            self.send_initial(message);
        }
    }

    fn spawn(&mut self, spec: &Arc<ActorSpec>) -> bool {
        let Some(node) = self.types.get(&spec.factory).cloned() else {
            return false;
        };
        #[derive(Serialize)]
        struct Spawned<'a> {
            id: &'a str,
            factory: &'a str,
            spec: &'a ActorSpec,
        }
        let spawned = Spawned {
            id: &spec.id,
            factory: &spec.factory,
            spec,
        };
        self.observe("mag.actor_spawned", spawned);
        let worker = match &node.work {
            Work::Config(kind) => Worker::Config(kind.clone()),
            Work::Structural(structural) => Worker::Structural(structural.clone()),
        };
        let actor = Actor {
            spec: spec.clone(),
            node,
            worker,
            ready: false,
            open_firings: Vec::new(),
            busy_since: Instant::now(),
        };
        self.actors.insert(spec.id.clone(), actor);
        true
    }

    /// Kills those of `ids` that live, and says what the whole change came to.
    fn kill(&mut self, ids: &[String], reason: KillReason, spawned: Vec<String>) {
        let mut killed = Vec::new();
        let mut noops = Vec::new();
        for id in ids {
            match self.actors.remove(id) {
                Some(actor) => {
                    if let Worker::Config(_) = actor.worker {
                        self.cancel(id, "retired");
                    }
                    killed.push(id);
                }
                None => {
                    let known = self.graph.home_of(id).is_some();
                    let flavor = if known {
                        "already-dead"
                    } else {
                        "never-existed"
                    };
                    noops.push(json!({"op": "kill", "id": id, "flavor": flavor}));
                }
            }
        }
        for id in &killed {
            self.observe("mag.actor_killed", json!({"id": id, "reason": reason}));
        }
        if spawned.is_empty() && killed.is_empty() {
            self.observe("mag.modification_noop", json!({"noops": lua_list(&noops)}));
        } else {
            self.observe(
                "mag.modification_applied",
                json!({"spawned": lua_list(&spawned), "killed": lua_list(&killed)}),
            );
        }
    }

    fn cancel(&mut self, id: &str, reason: &str) {
        self.tell(json!({"kind": "graph.node.cancel", "node_id": id, "reason": reason}));
    }

    /// Takes a node's answer to a firing. An answer to a firing that is not open,
    /// or is not this run's, changes nothing.
    pub(crate) fn answer(&mut self, body: &Body) {
        let (Some(id), Some(firing_id)) = (text(body, "node_id"), text(body, "firing_id")) else {
            return;
        };
        let is_open = self.actors.get(id).is_some_and(|actor| {
            matches!(actor.worker, Worker::Config(_))
                && actor.open_firings.iter().any(|open| open == firing_id)
        });
        if !is_open {
            return;
        }
        self.close_firing(id, firing_id);
        match read_answer(body) {
            Ok((wire, value)) => match self.output(id, wire, Payload::of(value)) {
                Ok(arrival) => {
                    self.route(arrival);
                    self.say_unit(id);
                }
                Err(error) => self.fail(id, "external-node", error, None),
            },
            Err(error) => self.fail(id, "external-node", error, None),
        }
        self.finish_step();
    }

    /// Takes a packet from the host.
    pub(crate) fn host_input(
        &mut self,
        session_id: &str,
        binding: &str,
        name: &str,
        packet: &Value,
    ) -> Result<(), String> {
        let ports = self.host_ports.as_mut();
        let ports = ports
            .filter(|_| session_id == self.about.session_id)
            .ok_or("stale host binding")?;
        let (to, packet) = ports.admit(binding, name, packet)?;
        self.send_value(to, packet);
        self.finish_step();
        Ok(())
    }

    /// Takes the reply of a workflow for the node that waits for it. False when
    /// there is no such node, or its input is of another type.
    pub(crate) fn deferred_reply(&mut self, node: &str, value: &Value) -> bool {
        let Some(actor) = self.actors.get(node) else {
            return false;
        };
        let input = actor.spec.input.clone();
        if input.ty.violation(value).is_some() {
            return false;
        }
        self.send_value(input, value.clone());
        self.finish_step();
        true
    }

    fn send_value(&mut self, to: Port, value: Value) {
        self.send_initial(&InitialMessage::plain(to, value));
    }

    /// Fires an actor with a message no output has made. False when it does not live.
    pub(crate) fn resume(&mut self, id: &str, message: Value) -> bool {
        if !self.actors.contains_key(id) {
            return false;
        }
        self.fire(id, None, Payload::of(message));
        self.finish_step();
        true
    }

    /// Passes a signal on to a node that takes signals of that name.
    pub(crate) fn signal(&mut self, body: &Body) {
        let (Some(id), Some(name), Some(message)) = (
            text(body, "node_id"),
            text(body, "name"),
            body.get("message"),
        ) else {
            return;
        };
        let takes_it = self.actors.get(id).is_some_and(|actor| {
            matches!(actor.worker, Worker::Config(_)) && actor.node.takes_signal(name)
        });
        if takes_it {
            self.tell(json!({
                "kind": "graph.node.signal", "node_id": id, "name": name, "message": message,
            }));
        }
    }

    /// Asks every node to end what it is doing. Each still answers its firings, so
    /// the run goes on from there.
    pub(crate) fn interrupt(&mut self) {
        let in_config = |(id, actor): (&String, &Actor)| {
            matches!(actor.worker, Worker::Config(_)).then(|| id.clone())
        };
        let ids: Vec<String> = self.actors.iter().filter_map(in_config).collect();
        for id in ids {
            self.cancel(&id, "interrupt");
        }
        self.observe("mag.run_interrupted", json!({}));
    }

    /// Does what the last step has triggered, and what that triggers. Then a result
    /// that waited for it is the run's.
    fn finish_step(&mut self) {
        while let Some(triggered) = self.triggered.pop_front() {
            if let Err(error) = self.operate(&triggered) {
                self.triggered.clear();
                self.end.waiting = None;
                self.end.failed = Some(error);
            }
        }
        if let Some(settlement) = self.end.waiting.take() {
            self.complete(settlement);
        }
    }

    fn operate(&mut self, triggered: &Triggered) -> Result<(), String> {
        let operation = &triggered.operation;
        let id = &operation.id;
        let change = materialize(operation, &triggered.value, &self.graph, &self.types)
            .map_err(|error| format!("operation {id:?} materialization failed: {error}"))?;
        self.apply_checked(&change)
            .map_err(|error| format!("operation {id:?} delta rejected: {error}"))
    }

    /// Says that the run has failed: nothing goes on from here but what was already under way.
    fn fail(&mut self, actor: &str, failure: &str, error: String, value: Option<Value>) {
        let mut failed = json!({"from": actor, "failure": failure, "error": error});
        if let Some(value) = value {
            failed["value"] = value;
        }
        self.observe("mag.run_failed", failed);
        self.end.failed = Some(error);
    }

    /// Says what happened.
    fn observe(&mut self, kind: &str, fields: impl Serialize) {
        #[derive(Serialize)]
        struct Event<'a, T> {
            kind: &'a str,
            run_id: &'a str,
            observation_seq: u64,
            at_ms: u64,
            #[serde(flatten)]
            fields: T,
        }
        self.counts.events += 1;
        self.lines.say(&Event {
            kind,
            run_id: &self.about.run_id,
            observation_seq: self.counts.events,
            at_ms: now_ms(),
            fields,
        });
    }

    /// Says something to a node or a host.
    fn tell(&mut self, message: impl Serialize) {
        self.lines.say(&Told {
            run_id: &self.about.run_id,
            message,
        });
    }
}

/// The wire and the value of an answer, or why it has none.
fn read_answer(body: &Body) -> Result<(&str, Value), String> {
    if body.len() != 5 {
        return Err(
            "expected graph.node.done with run_id, node_id, firing_id and only output or error"
                .into(),
        );
    }
    match (body.get("output"), body.get("error")) {
        (None, Some(Value::String(error))) if !error.is_empty() => Err(error.clone()),
        (Some(Value::Object(output)), None) if output.len() == 2 => {
            match (output.get("wire"), output.get("value")) {
                (Some(Value::String(wire)), Some(value)) => Ok((wire, value.clone())),
                _ => Err("expected output with wire and value".into()),
            }
        }
        _ => Err("expected one output {wire,value} or an error string".into()),
    }
}

/// A list in an event. Lua writes an empty one as `{}`, and those who read events expect that.
fn lua_list<T: Serialize>(items: &[T]) -> Value {
    if items.is_empty() {
        json!({})
    } else {
        json!(items)
    }
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |since| since.as_millis() as u64)
}
