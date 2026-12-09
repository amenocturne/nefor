//! What routing exchanges with the rest of the run: the work host and its
//! `done` answers, the lifecycle events it emits, and the injected sinks.

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use super::super::firing::Activation;
use super::super::inventory::{ActorRecord, Inventory, LogLevel};
use super::super::topology::Topology;
use super::super::value::{
    DiscardToken, FeedbackToken, Observation, PrivateFeedback, TypedArrival,
};
use super::ResultArrival;

/// One assembled activation on its way to a node: the input port that
/// assembled it and the values it carries.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fire {
    pub(crate) port: String,
    pub(crate) activation: Activation,
}

impl Fire {
    /// The activation's payloads: the one payload of a single value, else the
    /// list of them.
    pub(crate) fn observed_value(&self) -> Value {
        match self.activation.messages.as_slice() {
            [one] => one.message.clone(),
            messages => Value::Array(messages.iter().map(|m| m.message.clone()).collect()),
        }
    }
}

/// Where node work runs. Every call may produce `done` answers synchronously;
/// the host pushes them onto `answers` in the order the node produced them,
/// and routing applies them as soon as the call returns. Answers that come
/// later go to [`super::Run::on_done`].
pub(crate) trait WorkHost {
    /// Constructs the node instance at its first assembled activation. An
    /// error fails the run with reason `construct`.
    fn open(&mut self, record: &ActorRecord, answers: &mut Vec<Done>) -> Result<(), String>;

    /// Hands one assembled activation to the node.
    fn fire(&mut self, id: &str, firing_id: &str, fire: &Fire, answers: &mut Vec<Done>);

    /// Hands the node its owner's result: a firing with no arrival.
    fn resume(&mut self, id: &str, firing_id: &str, message: &Value, answers: &mut Vec<Done>);

    /// The node left the graph: settle and forget it. Called only for nodes
    /// that opened.
    fn kill(&mut self, id: &str);
}

/// The status a node reports for a firing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Status {
    Ok,
    /// A failure without a `failure` tag routes nothing and fails nothing.
    Failed {
        failure: Option<String>,
        value: Option<Value>,
    },
}

/// One value a node produced, in production order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Output {
    /// `{kind = <output wire>, value, ...}`.
    pub(crate) message: Value,
    pub(crate) observation: Option<Observation>,
    pub(crate) discard_tool_batch: Option<DiscardToken>,
}

impl Output {
    pub(crate) fn new(message: Value) -> Self {
        Self {
            message,
            observation: None,
            discard_tool_batch: None,
        }
    }
}

/// A node's answer. With a firing id it answers that firing; without one it
/// closes the node's oldest open firing when it carries a status or outputs.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Done {
    pub(crate) firing_id: Option<String>,
    pub(crate) status: Option<Status>,
    pub(crate) outputs: Vec<Output>,
}

/// One arrival a firing consumed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FiringArrival {
    pub(crate) arrival_id: String,
    pub(crate) edge_id: Option<String>,
    pub(crate) wire: String,
}

/// A published arrival: the payload that became a bus fact.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ArrivalFact {
    pub(crate) arrival_id: String,
    pub(crate) from: Option<String>,
    pub(crate) edge_id: Option<String>,
    pub(crate) wire: String,
    pub(crate) semantic_type_id: String,
    pub(crate) semantic_type: Value,
    pub(crate) constructor_id: Option<String>,
    /// The observation when the factory gave one, else the payload.
    pub(crate) value: Value,
    pub(crate) control_metadata: Option<Value>,
}

/// The lifecycle events routing emits.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RunEvent {
    Arrival(Box<ArrivalFact>),
    /// A resume has no port, shape or arrivals.
    Firing {
        id: String,
        firing_id: String,
        port: Option<String>,
        shape: Option<&'static str>,
        arrivals: Vec<FiringArrival>,
    },
    ActorReady {
        id: String,
    },
    ActorBusy {
        id: String,
    },
    ActorIdle {
        id: String,
        busy_ms: i64,
    },
    RunFailed {
        from: String,
        failure: String,
        error: String,
        value: Option<Value>,
    },
    EmissionIgnored {
        from: String,
        message_kind: Option<String>,
        reason: &'static str,
    },
}

impl RunEvent {
    pub(crate) fn arrival(arrival: &TypedArrival) -> Self {
        RunEvent::Arrival(Box::new(ArrivalFact {
            arrival_id: arrival.arrival_id.clone(),
            from: arrival.from.clone(),
            edge_id: arrival.edge_id.clone(),
            wire: arrival.protocol_wire.clone(),
            semantic_type_id: arrival.type_id.clone(),
            semantic_type: arrival.r#type.clone(),
            constructor_id: arrival.constructor_id.clone(),
            value: match &arrival.observation {
                Some(observation) => Value::Object(observation.fields().clone()),
                None => arrival.payload.clone(),
            },
            control_metadata: arrival.control_metadata.clone(),
        }))
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            RunEvent::Arrival(_) => "mag.arrival",
            RunEvent::Firing { .. } => "mag.firing",
            RunEvent::ActorReady { .. } => "mag.actor_ready",
            RunEvent::ActorBusy { .. } => "mag.actor_busy",
            RunEvent::ActorIdle { .. } => "mag.actor_idle",
            RunEvent::RunFailed { .. } => "mag.run_failed",
            RunEvent::EmissionIgnored { .. } => "mag.emission_ignored",
        }
    }

    /// The wire body, with the fields the Lua kernel emits; absent optional
    /// fields are left out as Lua's `nil` is.
    pub(crate) fn to_json(&self) -> Value {
        let mut body = Map::new();
        body.insert("kind".into(), json!(self.kind()));
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                body.insert(key.into(), value);
            }
        };
        match self {
            RunEvent::Arrival(fact) => {
                let ArrivalFact {
                    arrival_id,
                    from,
                    edge_id,
                    wire,
                    semantic_type_id,
                    semantic_type,
                    constructor_id,
                    value,
                    control_metadata,
                } = fact.as_ref();
                put("arrival_id", Some(json!(arrival_id)));
                put("from", from.as_ref().map(|v| json!(v)));
                put("edge_id", edge_id.as_ref().map(|v| json!(v)));
                put("wire", Some(json!(wire)));
                put("semantic_type_id", Some(json!(semantic_type_id)));
                put("semantic_type", Some(semantic_type.clone()));
                put("constructor_id", constructor_id.as_ref().map(|v| json!(v)));
                put("value", Some(value.clone()));
                put("control_metadata", control_metadata.clone());
            }
            RunEvent::Firing {
                id,
                firing_id,
                port,
                shape,
                arrivals,
            } => {
                put("id", Some(json!(id)));
                put("firing_id", Some(json!(firing_id)));
                put("port", port.as_ref().map(|port| json!(port)));
                put("shape", shape.map(|shape| json!(shape)));
                let arrivals: Vec<Value> = arrivals
                    .iter()
                    .map(|arrival| {
                        let mut entry = Map::new();
                        entry.insert("arrival_id".into(), json!(arrival.arrival_id));
                        if let Some(edge_id) = &arrival.edge_id {
                            entry.insert("edge_id".into(), json!(edge_id));
                        }
                        entry.insert("wire".into(), json!(arrival.wire));
                        Value::Object(entry)
                    })
                    .collect();
                // Lua's empty table decodes as an empty object.
                let arrivals = if arrivals.is_empty() {
                    Value::Object(Map::new())
                } else {
                    Value::Array(arrivals)
                };
                put("arrivals", Some(arrivals));
            }
            RunEvent::ActorReady { id } | RunEvent::ActorBusy { id } => {
                put("id", Some(json!(id)));
            }
            RunEvent::ActorIdle { id, busy_ms } => {
                put("id", Some(json!(id)));
                put("busy_ms", Some(json!(busy_ms)));
            }
            RunEvent::RunFailed {
                from,
                failure,
                error,
                value,
            } => {
                put("from", Some(json!(from)));
                put("failure", Some(json!(failure)));
                put("error", Some(json!(error)));
                put("value", value.clone());
            }
            RunEvent::EmissionIgnored {
                from,
                message_kind,
                reason,
            } => {
                put("from", Some(json!(from)));
                put("message_kind", message_kind.as_ref().map(|v| json!(v)));
                put("reason", Some(json!(reason)));
            }
        }
        Value::Object(body)
    }
}

/// A host token whose value routing dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropped {
    /// The tool batch the value answered, with the reason.
    ToolBatch(DiscardToken, &'static str),
}

/// What output observation decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Observed {
    /// The output stops here: no persistence, no publication, no routing.
    Rejected,
    /// The output continues; a terminal output reached the result boundary.
    Accepted { terminal: bool },
}

pub(crate) type EventSink = Box<dyn FnMut(RunEvent)>;
pub(crate) type LogSink = Box<dyn FnMut(LogLevel, &str)>;
/// `(node, observed output, arrival ordinal) -> persisted artifact`.
pub(crate) type PersistOutput = Box<dyn FnMut(&str, &Map<String, Value>, u64) -> Option<Value>>;
pub(crate) type ObserveOutput = Box<dyn FnMut(&mut Topology, &mut Occurrence<'_>) -> Observed>;
/// `(topology, inventory, node, wire, observed output, arrival, ordinal) ->
/// feedback hand-off`.
pub(crate) type DeferFeedback = Box<
    dyn FnMut(
        &Topology,
        &Inventory<'_>,
        &str,
        &str,
        &Map<String, Value>,
        &TypedArrival,
        u64,
    ) -> Option<PrivateFeedback>,
>;
pub(crate) type DroppedSink = Box<dyn FnMut(Dropped)>;
pub(crate) type RoutedSink = Box<dyn FnMut(FeedbackToken)>;
pub(crate) type Clock = Box<dyn FnMut() -> i64>;

/// The sinks routing is wired to. Each defaults to doing nothing, the clock
/// to zero, and observation to accepting every output as non-terminal.
pub(crate) struct RunHooks {
    pub(crate) events: EventSink,
    pub(crate) log: LogSink,
    pub(crate) persist_output: PersistOutput,
    pub(crate) observe_output: ObserveOutput,
    pub(crate) defer_feedback: Option<DeferFeedback>,
    pub(crate) dropped: DroppedSink,
    pub(crate) arrival_routed: RoutedSink,
    /// Stamps the busy windows (`mag.actor_idle`'s `busy_ms`).
    pub(crate) now_ms: Clock,
}

impl Default for RunHooks {
    fn default() -> Self {
        Self {
            events: Box::new(|_| {}),
            log: Box::new(|_, _| {}),
            persist_output: Box::new(|_, _, _| None),
            observe_output: Box::new(|_, _| Observed::Accepted { terminal: false }),
            defer_feedback: None,
            dropped: Box::new(|_| {}),
            arrival_routed: Box::new(|_| {}),
            now_ms: Box::new(|| 0),
        }
    }
}

/// Publishes an arrival's payload as a bus fact, once per arrival id.
pub(super) fn publish(
    published: &mut HashSet<String>,
    events: &mut EventSink,
    arrival: &TypedArrival,
) {
    if published.insert(arrival.arrival_id.clone()) {
        events(RunEvent::arrival(arrival));
    }
}

/// One output occurrence while it is being observed. Observation may persist
/// it (once; later calls return the same artifact) and publish its arrival
/// before routing resumes.
pub(crate) struct Occurrence<'a> {
    pub(super) sender: &'a str,
    pub(super) wire: &'a str,
    pub(super) observed: &'a Map<String, Value>,
    pub(super) arrival: &'a mut TypedArrival,
    pub(super) ordinal: u64,
    pub(super) persist_output: &'a mut PersistOutput,
    pub(super) persisted: &'a mut Option<Option<Value>>,
    pub(super) published: &'a mut HashSet<String>,
    pub(super) events: &'a mut EventSink,
    pub(super) arrival_seq: &'a mut u64,
}

impl Occurrence<'_> {
    pub(crate) fn sender(&self) -> &str {
        self.sender
    }

    pub(crate) fn wire(&self) -> &str {
        self.wire
    }

    /// The observed output: the payload fields plus `semantic_type`,
    /// `semantic_type_id`, `constructor_id` and `arrival_id`.
    pub(crate) fn observed(&self) -> &Map<String, Value> {
        self.observed
    }

    pub(crate) fn arrival(&self) -> &TypedArrival {
        self.arrival
    }

    /// The arrival about to be routed; observation may withdraw its tokens.
    pub(crate) fn arrival_mut(&mut self) -> &mut TypedArrival {
        self.arrival
    }

    pub(crate) fn ordinal(&self) -> u64 {
        self.ordinal
    }

    /// Persists the occurrence on the first call.
    pub(crate) fn persist(&mut self) -> Option<&Value> {
        if self.persisted.is_none() {
            *self.persisted = Some((self.persist_output)(
                self.sender,
                self.observed,
                self.ordinal,
            ));
        }
        self.persisted.as_ref().and_then(Option::as_ref)
    }

    pub(crate) fn publish_arrival(&mut self) {
        publish(self.published, self.events, self.arrival);
    }

    /// Publishes a reshaped result as the boundary's own arrival, before
    /// routing resumes.
    pub(crate) fn synthesize_result(&mut self, result: ResultArrival) -> (Option<Value>, String) {
        super::synthesize(
            self.arrival_seq,
            self.persist_output,
            self.published,
            self.events,
            result,
        )
    }
}
