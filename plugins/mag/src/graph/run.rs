//! Everything between a node's output and its destination, for one run.
//!
//! Nodes never see the bus or each other: this is the delivery layer. It
//! composes the inventory (lifecycle), one [`FiringMachine`] per actor input
//! (input contracts) and [`Topology`] (routes and transforms) into the
//! id-signed value flow:
//!
//! * Firing by input contract. A delivered value feeds the destination's
//!   firing machine; one assembled activation per complete input.
//! * Lazy opening. A node is opened in its work host at its first assembled
//!   activation (`mag.actor_ready`); an actor whose contract is never
//!   satisfied never opens.
//! * Runtime-emitted status types. When a node reports success the runtime
//!   emits `mag.Unit` along that node's `mag.Unit` routes; on a failure, the
//!   failure-typed output, or a run failure when nothing routes it.
//!
//! What a node does happens in its [`WorkHost`], or in a config actor when
//! its declaration names one (`run.send`). Routing hands the host one
//! activation per firing and gets back [`Done`] answers carrying the node's
//! outputs, in order, and the status it reported. The structural nodes
//! ([`Structural`]) answer here, without a host.
//!
//! Values may carry opaque tokens from the work host. Routing never
//! interprets them; it reports a dropped value through `dropped`.

pub(crate) mod event;
mod external;
mod output;

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{json, Map, Value};

use event::{publish, EventSink};
pub(crate) use event::{
    Done, Dropped, Fire, FiringArrival, Observed, Occurrence, Output, RunEvent, RunHooks, Status,
    WorkHost,
};

use super::firing::{FiringMachine, InputKind, SemanticInput};
use super::inventory::{ActorRecord, Inventory, InventoryHooks, Lifecycle, LogLevel, Rejected};
use super::registry::Registry;
use super::shape::Shape;
use super::structural::{self, Structural};
use super::topology::{Delivery, InitialMessage, RouteHost, Topology, TopologyError};
use super::value::{ArrivalFields, DiscardToken, Observation, TypedArrival};

const UNIT: &str = "mag.Unit";

/// Why routing stopped.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(crate) enum RunError {
    #[error(transparent)]
    Topology(#[from] TopologyError),
    /// The work host raised an error inside a call that could not return it.
    #[error("work host failed: {0}")]
    Host(String),
}

/// The DynamicList stream one output wire is in.
#[derive(Debug, Clone, Default)]
struct DynamicRoute {
    /// The last completed collection sequence.
    cursor: u64,
    active: Option<DynamicStream>,
}

#[derive(Debug, Clone)]
struct DynamicStream {
    collection: String,
    sequence: u64,
    next_index: u64,
}

/// Per-node routing state, dropped when the node leaves the graph.
#[derive(Debug, Default)]
struct Nodes {
    /// id -> (port, machine), in declaration order.
    machines: HashMap<String, Vec<(String, FiringMachine)>>,
    /// Nodes whose instance opened.
    ready: HashSet<String>,
    /// id -> busy-since stamp while the node has an open firing.
    busy: HashMap<String, i64>,
    /// id -> firings the node has not answered, oldest first.
    open_firings: HashMap<String, Vec<String>>,
    /// id -> wire -> DynamicList protocol state.
    dynamic_streams: HashMap<String, HashMap<String, DynamicRoute>>,
    /// The structural nodes that opened.
    structural: HashMap<String, structural::Node>,
}

impl Nodes {
    fn forget(&mut self, id: &str) {
        self.machines.remove(id);
        self.structural.remove(id);
        self.dynamic_streams.remove(id);
        self.ready.remove(id);
        self.busy.remove(id);
        self.open_firings.remove(id);
    }
}

/// The node left the graph: its work host settles and forgets it, then
/// routing drops its firing state.
fn kill_node<H: WorkHost>(host: &mut H, nodes: &mut Nodes, id: &str) {
    if nodes.ready.contains(id) {
        host.kill(id);
    }
    nodes.forget(id);
}

/// One run's routing: the topology plus everything that is not topology.
pub(crate) struct Run<'r, H: WorkHost> {
    topology: Topology,
    routing: Routing<'r, H>,
}

struct Routing<'r, H: WorkHost> {
    inventory: Inventory<'r>,
    registry: &'r Registry,
    host: H,
    hooks: RunHooks,
    nodes: Nodes,
    /// Arrival ids whose payload became a bus fact.
    published: HashSet<String>,
    /// Stable id -> artifact descriptor.
    type_declarations: HashMap<String, Value>,
    arrival_seq: u64,
    firing_seq: u64,
}

impl<'r, H: WorkHost> Run<'r, H> {
    pub(crate) fn new(
        inventory: Inventory<'r>,
        registry: &'r Registry,
        host: H,
        hooks: RunHooks,
    ) -> Self {
        Self {
            topology: Topology::new(),
            routing: Routing {
                inventory,
                registry,
                host,
                hooks,
                nodes: Nodes::default(),
                published: HashSet::new(),
                type_declarations: HashMap::new(),
                arrival_seq: 0,
                firing_seq: 0,
            },
        }
    }

    pub(crate) fn topology(&self) -> &Topology {
        &self.topology
    }

    pub(crate) fn topology_mut(&mut self) -> &mut Topology {
        &mut self.topology
    }

    pub(crate) fn inventory(&self) -> &Inventory<'r> {
        &self.routing.inventory
    }

    #[cfg(test)]
    pub(crate) fn host_mut(&mut self) -> &mut H {
        &mut self.routing.host
    }

    /// Applies a modification's actors and kills to the inventory. Each kill
    /// lets the work host settle the dying node and drops its routing state
    /// before `hooks.killed` sees it.
    pub(crate) fn apply_actors(
        &mut self,
        modification: &Value,
        index_sequences: &HashMap<String, u64>,
        hooks: &mut dyn InventoryHooks,
        before_execute: impl FnOnce(),
    ) -> Result<BTreeSet<String>, Rejected> {
        struct Killing<'a, H: WorkHost> {
            registry: &'a Registry,
            hooks: &'a RunHooks,
            host: &'a mut H,
            nodes: &'a mut Nodes,
            inner: &'a mut dyn InventoryHooks,
        }
        impl<H: WorkHost> InventoryHooks for Killing<'_, H> {
            fn log(&mut self, level: LogLevel, message: &str) {
                self.inner.log(level, message);
            }
            fn spawned(&mut self, record: &ActorRecord) {
                self.inner.spawned(record);
            }
            fn killed(&mut self, record: &ActorRecord) {
                if self.registry.send(&record.factory).is_some() {
                    external::cancel(self.hooks, &record.id, "retired");
                    self.nodes.forget(&record.id);
                } else if Structural::of(&record.factory).is_some() {
                    self.nodes.forget(&record.id);
                } else {
                    kill_node(self.host, self.nodes, &record.id);
                }
                self.inner.killed(record);
            }
        }
        let routing = &mut self.routing;
        let mut hooks = Killing {
            registry: routing.registry,
            hooks: &routing.hooks,
            host: &mut routing.host,
            nodes: &mut routing.nodes,
            inner: hooks,
        };
        routing
            .inventory
            .apply(modification, index_sequences, &mut hooks, before_execute)
    }

    /// Sends one initial message through its transforms to its target.
    pub(crate) fn initial(&mut self, message: &InitialMessage) -> Result<(), RunError> {
        self.topology.initial(&mut self.routing, message)
    }

    pub(crate) fn register_type_declarations(&mut self, declarations: &Map<String, Value>) {
        for (id, descriptor) in declarations {
            self.routing
                .type_declarations
                .insert(id.clone(), descriptor.clone());
        }
    }

    /// The next `arrival:<n>` id and its ordinal.
    #[cfg(test)]
    pub(crate) fn next_arrival_id(&mut self) -> (String, u64) {
        self.routing.next_arrival_id()
    }

    /// A node's `done`: route its outputs in order, close the firing it
    /// answers and apply its status. A done from a node the runtime no longer
    /// routes is ignored, each output reported.
    pub(crate) fn on_done(&mut self, id: &str, done: Done) -> Result<(), RunError> {
        self.routing.on_done(&mut self.topology, id, done)
    }

    /// Delivers one typed value to a destination id.
    #[cfg(test)]
    pub(crate) fn deliver(&mut self, dest_id: &str, arrival: TypedArrival) -> Result<(), RunError> {
        self.routing.deliver(&mut self.topology, dest_id, arrival)
    }

    /// Emits the runtime status type for a completion.
    #[cfg(test)]
    pub(crate) fn apply_completion(&mut self, id: &str, status: Status) -> Result<(), RunError> {
        self.routing
            .apply_completion(&mut self.topology, id, status)
    }

    /// Publishes the result node's output, which has only the terminal
    /// consumer. Returns the arrival id.
    pub(crate) fn synthesize_result(&mut self, result: ResultArrival) -> String {
        let routing = &mut self.routing;
        synthesize(
            &mut routing.arrival_seq,
            &mut routing.published,
            &mut routing.hooks.events,
            result,
        )
    }

    /// Hands an actor its owner's result as a firing with no arrival,
    /// opening the actor first when it has not opened.
    pub(crate) fn resume(&mut self, id: &str, message: &Value) -> Result<bool, RunError> {
        self.routing
            .activate(&mut self.topology, id, Activate::Resume(message))
    }

    /// Whether this id opened: true only for actors that began work.
    #[cfg(test)]
    pub(crate) fn is_ready(&self, id: &str) -> bool {
        self.routing.nodes.ready.contains(id)
    }
}

/// A value the result boundary's steps reshaped, published as the output of
/// a synthetic node (`mag.result`) whose only consumer is the boundary.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResultArrival {
    pub(crate) id: String,
    pub(crate) wire: String,
    pub(crate) descriptor: Value,
    pub(crate) type_id: String,
    pub(crate) constructor_id: Option<String>,
    pub(crate) payload: Value,
    pub(crate) observation: Option<Observation>,
}

/// The next `arrival:<n>` id and its ordinal.
fn next_arrival_id(arrival_seq: &mut u64) -> (String, u64) {
    *arrival_seq += 1;
    (format!("arrival:{arrival_seq}"), *arrival_seq)
}

/// A fresh arrival from `fields` and its observed output.
fn output_arrival(
    arrival_seq: &mut u64,
    mut fields: ArrivalFields,
) -> (TypedArrival, Map<String, Value>) {
    let (arrival_id, _) = next_arrival_id(arrival_seq);
    fields.arrival_id = arrival_id;
    let source = TypedArrival::factory(fields);
    let mut observed = source.payload.as_object().cloned().unwrap_or_default();
    observed.insert("semantic_type".into(), source.r#type.clone());
    observed.insert("semantic_type_id".into(), json!(source.type_id));
    match &source.constructor_id {
        Some(constructor_id) => observed.insert("constructor_id".into(), json!(constructor_id)),
        None => observed.remove("constructor_id"),
    };
    observed.insert("arrival_id".into(), json!(source.arrival_id));
    (source, observed)
}

/// Publishes a synthetic result arrival.
fn synthesize(
    arrival_seq: &mut u64,
    published: &mut HashSet<String>,
    events: &mut EventSink,
    result: ResultArrival,
) -> String {
    let ResultArrival {
        id,
        wire,
        descriptor,
        type_id,
        constructor_id,
        payload,
        observation,
    } = result;
    let (arrival, _) = output_arrival(
        arrival_seq,
        ArrivalFields {
            from: Some(id.clone()),
            edge_id: Some(format!("kernel:{id}:{wire}")),
            protocol_wire: wire,
            r#type: descriptor,
            type_id,
            constructor_id,
            payload,
            observation,
            ..ArrivalFields::default()
        },
    );
    publish(published, events, &arrival);
    arrival.arrival_id
}

/// What an activation hands the node: an assembled firing, or its owner's
/// result with no arrival behind it.
enum Activate<'a> {
    Fire(Fire),
    Resume(&'a Value),
}

impl<H: WorkHost> RouteHost for Routing<'_, H> {
    type Error = RunError;

    fn dispatch(&mut self, topology: &mut Topology, delivery: Delivery) -> Result<(), RunError> {
        self.deliver(topology, &delivery.actor_id, delivery.arrival)
    }

    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &'static str) {
        (self.hooks.dropped)(Dropped::ToolBatch(token, reason));
    }
}

fn kind_of(message: &Value) -> Option<String> {
    message
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

impl<H: WorkHost> Routing<'_, H> {
    fn emit(&mut self, event: RunEvent) {
        (self.hooks.events)(event);
    }

    fn log(&mut self, level: LogLevel, message: &str) {
        (self.hooks.log)(level, message);
    }

    fn alive(&self, id: &str) -> bool {
        self.inventory.state_of(id) == Lifecycle::Alive
    }

    fn drop_tokens(&mut self, discard: Option<DiscardToken>, reason: &'static str) {
        if let Some(token) = discard {
            (self.hooks.dropped)(Dropped::ToolBatch(token, reason));
        }
    }

    #[cfg(test)]
    fn next_arrival_id(&mut self) -> (String, u64) {
        next_arrival_id(&mut self.arrival_seq)
    }

    fn is_open(&self, id: &str, firing_id: &str) -> bool {
        self.nodes
            .open_firings
            .get(id)
            .is_some_and(|open| open.iter().any(|candidate| candidate == firing_id))
    }

    /// Routes nothing from `done`: each output is reported and its tokens
    /// dropped; a done with no outputs is reported once.
    fn ignore(&mut self, id: &str, done: Done, reason: &'static str) {
        if done.outputs.is_empty() {
            self.emit(RunEvent::EmissionIgnored {
                from: id.to_owned(),
                message_kind: None,
                reason,
            });
        }
        for output in done.outputs {
            self.emit(RunEvent::EmissionIgnored {
                from: id.to_owned(),
                message_kind: kind_of(&output.message),
                reason,
            });
            self.drop_tokens(output.discard_tool_batch, reason);
        }
    }

    fn fail_outside_firing(&mut self, id: &str, failure: Option<String>, value: Option<Value>) {
        let failure = failure.unwrap_or_else(|| "mag.Failed".to_owned());
        let error = value
            .as_ref()
            .and_then(|value| value.get("error"))
            .and_then(Value::as_str)
            .filter(|error| !error.is_empty())
            .map_or_else(
                || format!("actor '{id}' failed outside any firing with {failure}"),
                str::to_owned,
            );
        self.log(LogLevel::Error, &error);
        self.emit(RunEvent::RunFailed {
            from: id.to_owned(),
            failure,
            error,
            value,
        });
    }

    fn on_done(&mut self, topology: &mut Topology, id: &str, done: Done) -> Result<(), RunError> {
        if !self.alive(id) {
            for output in done.outputs {
                self.emit(RunEvent::EmissionIgnored {
                    from: id.to_owned(),
                    message_kind: kind_of(&output.message),
                    reason: "actor_dead",
                });
                self.drop_tokens(output.discard_tool_batch, "feedback_target_dead");
            }
            return Ok(());
        }
        // Outputs route only as the answer to a firing that is still open:
        // one input, one output, returned with that firing's done.
        let Some(firing_id) = done.firing_id.clone() else {
            // A failure must never pass silently: one reported outside any
            // firing (while constructing, or from a steer) still fails the
            // run. Its outputs stay ignored.
            let failed = match &done.status {
                Status::Failed { failure, value } => Some((failure.clone(), value.clone())),
                Status::Ok => None,
            };
            self.ignore(id, done, "no_firing");
            if let Some((failure, value)) = failed {
                self.fail_outside_firing(id, failure, value);
            }
            return Ok(());
        };
        if !self.is_open(id, &firing_id) {
            // A replayed or late answer: its firing already closed.
            self.ignore(id, done, "no_open_firing");
            return Ok(());
        }
        let Done {
            status, outputs, ..
        } = done;
        for output in outputs {
            let kind = kind_of(&output.message);
            let mut fields = match self.factory_output_fields(id, kind.as_deref(), &output.message)
            {
                Ok(fields) => fields,
                Err(error) => {
                    self.log(LogLevel::Error, &error);
                    self.emit(RunEvent::RunFailed {
                        from: id.to_owned(),
                        failure: "typed-output".into(),
                        error,
                        value: None,
                    });
                    return Ok(());
                }
            };
            fields.observation = output.observation;
            fields.discard_tool_batch = output.discard_tool_batch;
            let tag = fields.protocol_wire.clone();
            self.route_output(topology, id, &tag, output.message, Some(fields))?;
        }
        self.close_firing(id, &firing_id);
        self.apply_completion(topology, id, status)
    }

    fn route_output(
        &mut self,
        topology: &mut Topology,
        sender_id: &str,
        tag: &str,
        message: Value,
        fields: Option<ArrivalFields>,
    ) -> Result<(), RunError> {
        if self.inventory.get(sender_id).is_none() {
            return Ok(());
        }
        let fields = match fields {
            Some(fields) => fields,
            None => {
                let Some(port) = topology.output_port(sender_id, tag) else {
                    return Ok(());
                };
                ArrivalFields {
                    from: Some(sender_id.to_owned()),
                    edge_id: Some(format!("kernel:{sender_id}:{tag}")),
                    type_id: port.type_id.clone(),
                    r#type: port.r#type.clone(),
                    constructor_id: Some(port.type_id.clone()),
                    protocol_wire: tag.to_owned(),
                    product_position: Some(-1),
                    payload: message,
                    ..ArrivalFields::default()
                }
            }
        };
        // Keep external delivery controls out of the observed result.
        let mut fields = fields;
        let private = if self
            .inventory
            .get(sender_id)
            .is_some_and(|actor| self.registry.send(&actor.factory).is_some())
        {
            fields.control_metadata.take()
        } else {
            None
        };
        let (mut source, observed) = output_arrival(&mut self.arrival_seq, fields);
        let observed_outcome = {
            let RunHooks {
                observe_output,
                events,
                ..
            } = &mut self.hooks;
            let mut occurrence = Occurrence {
                sender: sender_id,
                wire: tag,
                observed: &observed,
                arrival: &mut source,
                published: &mut self.published,
                events,
                arrival_seq: &mut self.arrival_seq,
            };
            observe_output(topology, &mut occurrence)
        };
        if observed_outcome == Observed::Rejected {
            return Ok(());
        }
        // The inspector follows a tool firing back to its input arrival.
        // Publish only its lookup keys, never cancellation or batch context.
        if let Some(refs) = private.as_ref().and_then(|m| m.get("tool_result_refs")) {
            source.control_metadata = Some(json!({"tool_result_refs": refs}));
        }
        publish(&mut self.published, &mut self.hooks.events, &source);
        if let Some(metadata) = private {
            source.control_metadata = Some(metadata);
        }
        topology.route(self, sender_id, tag, source)
    }

    /// A dead target drops the value with a log entry: the sender computed
    /// the send while the target lived. A live target feeds its firing
    /// machine, opened or not.
    fn deliver(
        &mut self,
        topology: &mut Topology,
        dest_id: &str,
        arrival: TypedArrival,
    ) -> Result<(), RunError> {
        let live = matches!(
            self.inventory.get(dest_id).map(ActorRecord::state),
            Some(state) if state != Lifecycle::Dead
        );
        if !live {
            self.drop_tokens(arrival.transport.discard_tool_batch, "feedback_target_dead");
            self.log(
                LogLevel::Info,
                &format!("send dropped: target '{dest_id}' is dead"),
            );
            return Ok(());
        }
        publish(&mut self.published, &mut self.hooks.events, &arrival);
        self.fire(topology, dest_id, arrival)
    }

    /// Feeds one arrival to the first port of the destination whose input
    /// contract accepts its wire, and dispatches every activation it
    /// assembles. No such port is a wiring bug that apply-time validation
    /// could not see; it fails the run rather than starving the destination.
    fn fire(
        &mut self,
        topology: &mut Topology,
        dest_id: &str,
        arrival: TypedArrival,
    ) -> Result<(), RunError> {
        publish(&mut self.published, &mut self.hooks.events, &arrival);
        self.ensure_machines(dest_id);
        let accepted = self.nodes.machines.get_mut(dest_id).and_then(|ports| {
            ports
                .iter_mut()
                .find(|(_, machine)| machine.accepts(&arrival.protocol_wire))
                .map(|(port, machine)| (port.clone(), machine.offer(&arrival)))
        });
        let Some((port, activations)) = accepted else {
            let detail = format!(
                "actor '{dest_id}' has no input port accepting tag '{}' (sent from '{}'); failing the run",
                arrival.protocol_wire,
                arrival.from.as_deref().unwrap_or("nil")
            );
            self.log(LogLevel::Error, &detail);
            self.emit(RunEvent::RunFailed {
                from: dest_id.to_owned(),
                failure: "no-input-port".into(),
                error: detail,
                value: None,
            });
            return Ok(());
        };
        for activation in activations {
            self.activate(
                topology,
                dest_id,
                Activate::Fire(Fire {
                    port: port.clone(),
                    activation,
                }),
            )?;
        }
        Ok(())
    }

    /// Builds the destination's firing machines once: one per declared input
    /// port, typed by the actor's compiled input.
    fn ensure_machines(&mut self, id: &str) {
        if self.nodes.machines.contains_key(id) {
            return;
        }
        let mut ports = Vec::new();
        let actor = self.inventory.get(id);
        let declaration = actor.and_then(|actor| self.registry.declaration(&actor.factory));
        let input = actor.and_then(|actor| actor.input.as_ref());
        let semantic = input
            .and_then(|input| input.get("type_id"))
            .and_then(Value::as_str)
            .map(|input_type_id| SemanticInput {
                input_type_id: input_type_id.to_owned(),
                kind: match input
                    .and_then(|input| input.get("type"))
                    .and_then(|ty| ty.get("kind"))
                    .and_then(Value::as_str)
                {
                    Some("product") => InputKind::Product,
                    _ => InputKind::Single,
                },
            });
        if let (Some(declaration), Some(semantic)) = (declaration, semantic) {
            let entries: Vec<(String, &Value)> = match declaration.get("inputs") {
                Some(Value::Object(inputs)) => inputs
                    .iter()
                    .map(|(port, shape)| (port.clone(), shape))
                    .collect(),
                Some(Value::Array(inputs)) => inputs
                    .iter()
                    .enumerate()
                    .map(|(index, shape)| ((index + 1).to_string(), shape))
                    .collect(),
                _ => Vec::new(),
            };
            for (port, shape) in entries {
                if let Ok(shape) = Shape::classify(shape) {
                    ports.push((port, FiringMachine::build(&shape, &[], semantic.clone())));
                }
            }
        }
        self.nodes.machines.insert(id.to_owned(), ports);
    }

    fn activate(
        &mut self,
        topology: &mut Topology,
        id: &str,
        activation: Activate<'_>,
    ) -> Result<bool, RunError> {
        let Some(record) = self
            .inventory
            .get(id)
            .filter(|record| record.state() == Lifecycle::Alive)
        else {
            return Ok(false);
        };
        if let Some(kind) = self.registry.send(&record.factory) {
            let params = record.params.clone();
            if self.nodes.ready.insert(id.to_owned()) {
                self.emit(RunEvent::ActorReady { id: id.to_owned() });
            }
            let firing_id = self.publish_firing(id, &activation);
            self.open_firing(id, &firing_id);
            external::send(&self.hooks, kind, id, &firing_id, params, activation);
            return Ok(true);
        }
        if let Some(structural) = Structural::of(&record.factory) {
            return self.activate_structural(topology, id, structural, activation);
        }
        if !self.nodes.ready.contains(id) {
            let factory = record.factory.clone();
            let mut answers = Vec::new();
            let opened = self.host.open(record, &mut answers);
            for done in answers {
                self.on_done(topology, id, done)?;
            }
            if let Err(error) = opened {
                let detail = format!("construct failed for '{id}' (factory '{factory}'): {error}");
                self.log(LogLevel::Error, &detail);
                self.emit(RunEvent::RunFailed {
                    from: id.to_owned(),
                    failure: "construct".into(),
                    error: detail,
                    value: None,
                });
                return Ok(false);
            }
            self.nodes.ready.insert(id.to_owned());
            self.emit(RunEvent::ActorReady { id: id.to_owned() });
        }
        let firing_id = self.publish_firing(id, &activation);
        self.open_firing(id, &firing_id);
        let mut answers = Vec::new();
        match &activation {
            Activate::Fire(fire) => self.host.fire(id, &firing_id, fire, &mut answers),
            Activate::Resume(message) => self.host.resume(id, &firing_id, message, &mut answers),
        }
        for done in answers {
            self.on_done(topology, id, done)?;
        }
        Ok(true)
    }

    /// Runs one firing of a structural node, opening the node first.
    fn activate_structural(
        &mut self,
        topology: &mut Topology,
        id: &str,
        structural: Structural,
        activation: Activate<'_>,
    ) -> Result<bool, RunError> {
        if !self.nodes.structural.contains_key(id) {
            let Some(record) = self.inventory.get(id) else {
                return Ok(false);
            };
            let factory = record.factory.clone();
            match structural.open(id, &record.params, record.operation_collection_seq()) {
                Ok(node) => {
                    self.nodes.structural.insert(id.to_owned(), node);
                }
                Err(error) => {
                    let detail =
                        format!("construct failed for '{id}' (factory '{factory}'): {error}");
                    self.log(LogLevel::Error, &detail);
                    self.emit(RunEvent::RunFailed {
                        from: id.to_owned(),
                        failure: "construct".into(),
                        error: detail,
                        value: None,
                    });
                    return Ok(false);
                }
            }
        }
        if self.nodes.ready.insert(id.to_owned()) {
            self.emit(RunEvent::ActorReady { id: id.to_owned() });
        }
        let firing_id = self.publish_firing(id, &activation);
        self.open_firing(id, &firing_id);
        let input = match &activation {
            Activate::Fire(fire) => fire.activation.messages.first().map_or_else(
                structural::Input::default,
                |message| structural::Input {
                    message: Some(&message.message),
                    collection_seq: message.arrival.collection_seq,
                },
            ),
            Activate::Resume(message) => structural::Input {
                message: Some(message),
                collection_seq: None,
            },
        };
        let Some(node) = self.nodes.structural.get_mut(id) else {
            return Ok(false);
        };
        let done = node.fire(id, input, &mut *self.hooks.next_collection_seq, firing_id);
        self.on_done(topology, id, done)?;
        Ok(true)
    }

    fn publish_firing(&mut self, id: &str, activation: &Activate<'_>) -> String {
        self.firing_seq += 1;
        let firing_id = format!("firing:{}", self.firing_seq);
        let (port, shape, arrivals) = match activation {
            Activate::Fire(fire) => (
                Some(fire.port.clone()),
                Some(fire.activation.shape.as_str()),
                fire.activation
                    .messages
                    .iter()
                    .map(|message| FiringArrival {
                        arrival_id: message.arrival.arrival_id.clone(),
                        edge_id: message.arrival.edge_id.clone(),
                        wire: message.arrival.protocol_wire.clone(),
                    })
                    .collect(),
            ),
            Activate::Resume(_) => (None, None, Vec::new()),
        };
        self.emit(RunEvent::Firing {
            id: id.to_owned(),
            firing_id: firing_id.clone(),
            port,
            shape,
            arrivals,
        });
        firing_id
    }

    /// A node is busy while it has a firing it has not answered. The first
    /// open firing opens the busy window; answering the last one closes it.
    fn open_firing(&mut self, id: &str, firing_id: &str) {
        self.nodes
            .open_firings
            .entry(id.to_owned())
            .or_default()
            .push(firing_id.to_owned());
        if !self.nodes.busy.contains_key(id) {
            let since = (self.hooks.now_ms)();
            self.nodes.busy.insert(id.to_owned(), since);
            self.emit(RunEvent::ActorBusy { id: id.to_owned() });
        }
    }

    fn close_firing(&mut self, id: &str, firing_id: &str) {
        let Some(open) = self.nodes.open_firings.get_mut(id) else {
            return;
        };
        let Some(index) = open.iter().position(|candidate| candidate == firing_id) else {
            return;
        };
        open.remove(index);
        if !open.is_empty() {
            return;
        }
        self.nodes.open_firings.remove(id);
        if let Some(since) = self.nodes.busy.remove(id) {
            let busy_ms = (self.hooks.now_ms)() - since;
            self.emit(RunEvent::ActorIdle {
                id: id.to_owned(),
                busy_ms,
            });
        }
    }

    /// Success emits `mag.Unit` along the actor's `mag.Unit` routes; with no
    /// such route nobody is notified. A failure emits its failure-typed
    /// output where that tag is consumed; an unconsumed failure would strand
    /// the run, so it fails the run with the failure's detail instead.
    fn apply_completion(
        &mut self,
        topology: &mut Topology,
        id: &str,
        status: Status,
    ) -> Result<(), RunError> {
        match status {
            Status::Ok => {
                self.route_output(topology, id, UNIT, json!({"kind": UNIT, "from": id}), None)
            }
            Status::Failed {
                failure: Some(failure),
                value,
            } => {
                if topology.output_port(id, &failure).is_some() {
                    let mut message = json!({"kind": failure, "from": id});
                    if let (Some(value), Some(fields)) = (value, message.as_object_mut()) {
                        fields.insert("value".into(), value);
                    }
                    return self.route_output(topology, id, &failure, message, None);
                }
                let error = value
                    .as_ref()
                    .and_then(|value| value.get("error"))
                    .and_then(Value::as_str)
                    .filter(|error| !error.is_empty())
                    .map_or_else(
                        || format!("actor '{id}' failed with {failure}"),
                        str::to_owned,
                    );
                self.emit(RunEvent::RunFailed {
                    from: id.to_owned(),
                    failure,
                    error,
                    value,
                });
                Ok(())
            }
            // Nothing can route a failure without a tag; leaving it would
            // strand the run.
            Status::Failed {
                failure: None,
                value,
            } => {
                self.emit(RunEvent::RunFailed {
                    from: id.to_owned(),
                    failure: "mag.Failed".into(),
                    error: format!("actor '{id}' failed without naming its failure"),
                    value,
                });
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests;
