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
//! What a node does happens in its [`WorkHost`]. Routing hands the host one
//! activation per firing and gets back [`Done`] answers carrying the node's
//! outputs, in order, and the status it reported.
//!
//! Values may carry opaque tokens from the work host. Routing never
//! interprets them; it reports a dropped value through `dropped` and a routed
//! feedback hand-off through `arrival_routed`.

pub(crate) mod event;
mod output;

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{json, Map, Value};

use event::{publish, EventSink, PersistOutput};
pub(crate) use event::{
    Done, Dropped, Fire, FiringArrival, Observed, Occurrence, Output, RunEvent, RunHooks, Status,
    WorkHost,
};

use super::firing::{FiringMachine, InputKind, SemanticInput};
use super::inventory::{ActorRecord, Inventory, InventoryHooks, Lifecycle, LogLevel, Rejected};
use super::registry::Registry;
use super::shape::Shape;
use super::topology::{Delivery, InitialMessage, RouteHost, Topology, TopologyError};
use super::value::{ArrivalFields, DiscardToken, Observation, TypedArrival};

const UNIT: &str = "mag.Unit";

/// Why routing stopped.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(crate) enum RunError {
    #[error(transparent)]
    Topology(#[from] TopologyError),
    #[error("actor '{actor}' has no descriptor for semantic id '{type_id}'")]
    NoDescriptor { actor: String, type_id: String },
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
}

impl Nodes {
    fn forget(&mut self, id: &str) {
        self.machines.remove(id);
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

    pub(crate) fn host(&self) -> &H {
        &self.routing.host
    }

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
            fn killed(&mut self, id: &str) {
                kill_node(self.host, self.nodes, id);
                self.inner.killed(id);
            }
        }
        let routing = &mut self.routing;
        let mut hooks = Killing {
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

    /// The descriptor of `type_id` as `actor_id` knows it: one of its
    /// outputs, its input, or a registered artifact declaration.
    pub(crate) fn descriptor_for_id(
        &self,
        actor_id: &str,
        type_id: &str,
    ) -> Result<&Value, RunError> {
        let actor = self.routing.inventory.get(actor_id);
        let ports = actor
            .and_then(|actor| actor.outputs.as_ref())
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(actor.and_then(|actor| actor.input.as_ref()));
        for port in ports {
            if port.get("type_id").and_then(Value::as_str) == Some(type_id) {
                if let Some(descriptor) = port.get("type") {
                    return Ok(descriptor);
                }
            }
        }
        self.routing
            .type_declarations
            .get(type_id)
            .ok_or_else(|| RunError::NoDescriptor {
                actor: actor_id.to_owned(),
                type_id: type_id.to_owned(),
            })
    }

    /// Publishes an arrival's payload as a bus fact, once per arrival id.
    pub(crate) fn publish_arrival(&mut self, arrival: &TypedArrival) {
        let routing = &mut self.routing;
        publish(&mut routing.published, &mut routing.hooks.events, arrival);
    }

    /// The next `arrival:<n>` id and its ordinal.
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
    pub(crate) fn deliver(&mut self, dest_id: &str, arrival: TypedArrival) -> Result<(), RunError> {
        self.routing.deliver(&mut self.topology, dest_id, arrival)
    }

    /// Hands one assembled activation to the node's work host, opening the
    /// node first when this is its first activation.
    pub(crate) fn activate(&mut self, id: &str, fire: Fire) -> Result<bool, RunError> {
        self.routing
            .activate(&mut self.topology, id, Activate::Fire(fire))
    }

    /// Emits the runtime status type for a completion.
    pub(crate) fn apply_completion(&mut self, id: &str, status: Status) -> Result<(), RunError> {
        self.routing
            .apply_completion(&mut self.topology, id, status)
    }

    /// Routes an output. Without `fields` it is a runtime-synthesized output
    /// whose type comes from the topology port that consumes it.
    pub(crate) fn route_output(
        &mut self,
        sender_id: &str,
        tag: &str,
        message: Value,
        fields: Option<ArrivalFields>,
    ) -> Result<(), RunError> {
        self.routing
            .route_output(&mut self.topology, sender_id, tag, message, fields)
    }

    /// Persists and publishes the result node's output, which has only the
    /// terminal consumer. Returns the artifact and the arrival id.
    pub(crate) fn synthesize_result(&mut self, result: ResultArrival) -> (Option<Value>, String) {
        let routing = &mut self.routing;
        synthesize(
            &mut routing.arrival_seq,
            &mut routing.hooks.persist_output,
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
    pub(crate) fn is_ready(&self, id: &str) -> bool {
        self.routing.nodes.ready.contains(id)
    }

    /// The node left the graph outside an inventory apply.
    pub(crate) fn kill(&mut self, id: &str) {
        kill_node(&mut self.routing.host, &mut self.routing.nodes, id);
    }

    /// Drops all routing state for an id.
    pub(crate) fn forget(&mut self, id: &str) {
        self.routing.nodes.forget(id);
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

/// A fresh arrival from `fields`, its observed output and its ordinal.
fn output_arrival(
    arrival_seq: &mut u64,
    mut fields: ArrivalFields,
) -> (TypedArrival, Map<String, Value>, u64) {
    let (arrival_id, ordinal) = next_arrival_id(arrival_seq);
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
    (source, observed, ordinal)
}

/// Persists and publishes a synthetic result arrival.
fn synthesize(
    arrival_seq: &mut u64,
    persist_output: &mut PersistOutput,
    published: &mut HashSet<String>,
    events: &mut EventSink,
    result: ResultArrival,
) -> (Option<Value>, String) {
    let ResultArrival {
        id,
        wire,
        descriptor,
        type_id,
        constructor_id,
        payload,
        observation,
    } = result;
    let (arrival, observed, ordinal) = output_arrival(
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
    let artifact = persist_output(&id, &observed, ordinal);
    publish(published, events, &arrival);
    (artifact, arrival.arrival_id)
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

    fn next_arrival_id(&mut self) -> (String, u64) {
        next_arrival_id(&mut self.arrival_seq)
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
        // The firing this done closes is chosen before its outputs route, so
        // a firing they open on this same node is not mistaken for it.
        let closing = match (&done.firing_id, &done.status) {
            (Some(firing_id), Some(_)) => Some(firing_id.clone()),
            (None, status) if status.is_some() || !done.outputs.is_empty() => self
                .nodes
                .open_firings
                .get(id)
                .and_then(|open| open.first().cloned()),
            _ => None,
        };
        let status = match (&done.firing_id, done.status) {
            // Outputs that close the oldest firing report it done.
            (None, None) if closing.is_some() => Some(Status::Ok),
            // Success with nothing left open settles nothing.
            (None, Some(Status::Ok)) if closing.is_none() => None,
            (_, status) => status,
        };
        for output in done.outputs {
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
        if let Some(firing_id) = closing {
            self.close_firing(id, &firing_id);
        }
        if let Some(status) = status {
            self.apply_completion(topology, id, status)?;
        }
        Ok(())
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
        let (mut source, observed, ordinal) = output_arrival(&mut self.arrival_seq, fields);
        let mut persisted: Option<Option<Value>> = None;
        let observed_outcome = {
            let RunHooks {
                observe_output,
                persist_output,
                events,
                ..
            } = &mut self.hooks;
            let mut occurrence = Occurrence {
                sender: sender_id,
                wire: tag,
                observed: &observed,
                arrival: &mut source,
                ordinal,
                persist_output,
                persisted: &mut persisted,
                published: &mut self.published,
                events,
                arrival_seq: &mut self.arrival_seq,
            };
            observe_output(topology, &mut occurrence)
        };
        let terminal = match observed_outcome {
            Observed::Rejected => return Ok(()),
            Observed::Accepted { terminal } => terminal,
        };
        let mut feedback = None;
        if !terminal && persisted.is_none() {
            if let Some(defer) = self.hooks.defer_feedback.as_mut() {
                feedback = defer(
                    topology,
                    &self.inventory,
                    sender_id,
                    tag,
                    &observed,
                    &source,
                    ordinal,
                );
            }
        }
        if feedback.is_none() && persisted.is_none() {
            persisted = Some((self.hooks.persist_output)(sender_id, &observed, ordinal));
        }
        let output_path = persisted
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(|artifact| artifact.get("output_path"))
            .filter(|path| path.is_string())
            .cloned();
        if let (false, Some(path)) = (terminal, output_path) {
            // Nonterminal outputs carry the path of the whole arrival artifact.
            if let Some(payload) = source.payload.as_object_mut() {
                payload.insert("output_path".into(), path.clone());
            }
            if let Some(observation) = &source.observation {
                let mut fields = observation.fields().clone();
                fields.insert("output_path".into(), path);
                source.observation = Some(Observation::new(fields));
            }
        }
        publish(&mut self.published, &mut self.hooks.events, &source);
        source.transport.private_feedback = feedback.clone();
        topology.route(self, sender_id, tag, source)?;
        if let Some(feedback) = feedback {
            (self.hooks.arrival_routed)(feedback.token);
        }
        Ok(())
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
            Status::Failed { failure: None, .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
