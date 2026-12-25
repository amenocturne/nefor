//! One run of a program: its actors, which are there from its start to its end, and
//! what they are doing. Values move through its graph as in [`routing`].
//!
//! Each thing that happens is said as an event, with the run and its place in the
//! run's order. What is for a node, or for a host, is said without them.

mod routing;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::host_ports::HostPorts;
use crate::lines::Lines;
use crate::nodes::{NodeType, NodeTypes, Work};
use crate::program::{ActorSpec, InitialMessage, Port, Program};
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

#[derive(Debug)]
pub(crate) struct Run {
    about: About,
    context: Value,
    program: Arc<Program>,
    actors: BTreeMap<String, Actor>,
    host_ports: Option<HostPorts>,
    assemblies: Assemblies,
    /// How the run has ended, once it has.
    outcome: Option<Outcome>,
    counts: Counts,
    lines: Lines,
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
struct Actor {
    spec: Arc<ActorSpec>,
    node: Arc<NodeType>,
    /// Whether it has fired.
    ready: bool,
    /// The firings it has not answered, and since when it has had any.
    open_firings: Vec<String>,
    busy_since: Instant,
}

impl Actor {
    fn is_in_config(&self) -> bool {
        matches!(self.node.work, Work::Config(_))
    }
}

impl Run {
    pub(crate) fn start(
        about: About,
        program: Arc<Program>,
        host_ports: Option<HostPorts>,
        types: &NodeTypes,
    ) -> Self {
        let mut run = Self {
            context: about.context(),
            about,
            program: program.clone(),
            actors: BTreeMap::new(),
            host_ports,
            assemblies: Assemblies::default(),
            outcome: None,
            counts: Counts::default(),
            lines: Lines::default(),
        };
        run.say_started();
        run.observe("mag.nodes_declared", json!({"nodes": program.nodes}));
        for spec in &program.actors {
            run.spawn(spec, types);
        }
        for message in &program.messages {
            run.send_initial(message);
        }
        run.settle_without_actors();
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
        self.outcome.take()
    }

    /// Ends every node, and gives the last lines of the run.
    pub(crate) fn end(mut self, outcome: &Outcome) -> Lines {
        let reason = match outcome {
            Outcome::Completed(_) => "run_complete",
            Outcome::Failed(_) => "run_failed",
            Outcome::Killed => "killed",
        };
        for id in self.nodes_in_config() {
            self.cancel(&id, "retired");
        }
        for id in std::mem::take(&mut self.actors).into_keys() {
            self.observe("mag.actor_killed", json!({"id": id, "reason": reason}));
        }
        self.lines
    }

    fn nodes_in_config(&self) -> Vec<String> {
        let actors = self.actors.iter();
        actors
            .filter(|(_, actor)| actor.is_in_config())
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn spawn(&mut self, spec: &Arc<ActorSpec>, types: &NodeTypes) {
        let Some(node) = types.get(&spec.factory).cloned() else {
            return;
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
        let actor = Actor {
            spec: spec.clone(),
            node,
            ready: false,
            open_firings: Vec::new(),
            busy_since: Instant::now(),
        };
        self.actors.insert(spec.id.clone(), actor);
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
            actor.is_in_config() && actor.open_firings.iter().any(|open| open == firing_id)
        });
        if !is_open {
            return;
        }
        self.close_firing(id, firing_id);
        let arrivals = read_answer(body).and_then(|outputs| {
            let said = outputs.into_iter();
            said.map(|output| self.output(id, &output.wire, output.value))
                .collect::<Result<Vec<_>, _>>()
        });
        match arrivals {
            Ok(arrivals) => arrivals.into_iter().for_each(|arrival| self.route(arrival)),
            Err(error) => self.fail(id, "external-node", error),
        }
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
        true
    }

    fn send_value(&mut self, to: Port, value: Value) {
        self.send_initial(&InitialMessage::plain(to, value));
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
        let takes_it = self
            .actors
            .get(id)
            .is_some_and(|actor| actor.is_in_config() && actor.node.takes_signal(name));
        if takes_it {
            self.tell(json!({
                "kind": "graph.node.signal", "node_id": id, "name": name, "message": message,
            }));
        }
    }

    /// Asks every node to end what it is doing. Each still answers its firings, so
    /// the run goes on from there.
    pub(crate) fn interrupt(&mut self) {
        for id in self.nodes_in_config() {
            self.cancel(&id, "interrupt");
        }
    }

    /// Ends the run this way, unless it has already.
    fn end_with(&mut self, outcome: Outcome) {
        self.outcome.get_or_insert(outcome);
    }

    /// Says that the run has failed: nothing goes on from here but what was already under way.
    fn fail(&mut self, actor: &str, failure: &str, error: String) {
        let failed = json!({"from": actor, "failure": failure, "error": error});
        self.observe("mag.run_failed", failed);
        self.end_with(Outcome::Failed(error));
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

/// One of the values that a node of the config answers with.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    wire: String,
    value: Value,
}

/// What a node has answered, which can be nothing, or its error.
fn read_answer(body: &Body) -> Result<Vec<Said>, String> {
    if body.len() != 5 {
        return Err(
            "expected graph.node.done with run_id, node_id, firing_id and only outputs or error"
                .into(),
        );
    }
    match (body.get("outputs"), body.get("error")) {
        (None, Some(Value::String(error))) if !error.is_empty() => Err(error.clone()),
        (Some(outputs), None) => Vec::deserialize(outputs)
            .map_err(|error| format!("expected a list of outputs {{wire, value}}: {error}")),
        _ => Err("expected a list of outputs or an error string".into()),
    }
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |since| since.as_millis() as u64)
}
