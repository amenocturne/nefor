use std::collections::HashSet;

use serde_json::{json, Map, Value};

use super::super::firing::Activation;
use super::super::inventory::LogLevel;
use super::super::topology::Topology;
use super::super::value::{Observation, TypedArrival};
use super::ResultArrival;

/// One assembled activation on its way to a node: the input port that
/// assembled it and the values it carries.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fire {
    pub(crate) port: String,
    pub(crate) activation: Activation,
}

/// The status a node reports for a firing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Status {
    Ok,
    /// A failure without a `failure` tag fails the run.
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
}

impl Output {
    pub(crate) fn new(message: Value) -> Self {
        Self {
            message,
            observation: None,
        }
    }
}

/// A node's answer to one firing: its whole output and its status. The host
/// names the firing; a done without one, or naming a firing that is no longer
/// open, routes nothing. A failure without a firing still fails the run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Done {
    pub(crate) firing_id: Option<String>,
    pub(crate) status: Status,
    pub(crate) outputs: Vec<Output>,
}

/// One arrival a firing consumed. It names the arrival and nothing else about
/// where it came from: a route's id is the JSON text of both its ports, types
/// included, and would make every firing tens of kilobytes long.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FiringArrival {
    pub(crate) arrival_id: String,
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

    /// The wire body; absent optional fields are left out.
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
                } = fact.as_ref();
                put("arrival_id", Some(json!(arrival_id)));
                put("from", from.as_ref().map(|v| json!(v)));
                put("edge_id", edge_id.as_ref().map(|v| json!(v)));
                put("wire", Some(json!(wire)));
                put("semantic_type_id", Some(json!(semantic_type_id)));
                put("semantic_type", Some(semantic_type.clone()));
                put("constructor_id", constructor_id.as_ref().map(|v| json!(v)));
                put("value", Some(value.clone()));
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
                    .map(|arrival| json!({"arrival_id": arrival.arrival_id, "wire": arrival.wire}))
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

/// What output observation decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Observed {
    /// The output stops here: no publication, no routing.
    Rejected,
    /// The output continues.
    Accepted,
}

pub(crate) type EventSink = Box<dyn FnMut(RunEvent)>;
pub(crate) type LogSink = Box<dyn FnMut(LogLevel, &str)>;
pub(crate) type ObserveOutput = Box<dyn FnMut(&mut Topology, &mut Occurrence<'_>) -> Observed>;
pub(crate) type Clock = Box<dyn FnMut() -> i64>;

/// The sinks routing is wired to. Each defaults to doing nothing, the clock
/// to zero, and observation to accepting every output as non-terminal.
pub(crate) struct RunHooks {
    pub(crate) context: Map<String, Value>,
    pub(crate) send: Box<dyn Fn(Map<String, Value>)>,
    pub(crate) events: EventSink,
    pub(crate) log: LogSink,
    pub(crate) observe_output: ObserveOutput,
    /// Stamps the busy windows (`mag.actor_idle`'s `busy_ms`).
    pub(crate) now_ms: Clock,
    /// The run's next DynamicList collection sequence.
    pub(crate) next_collection_seq: Box<dyn FnMut() -> u64>,
}

impl Default for RunHooks {
    fn default() -> Self {
        Self {
            context: Map::new(),
            send: Box::new(|_| {}),
            events: Box::new(|_| {}),
            log: Box::new(|_, _| {}),
            observe_output: Box::new(|_, _| Observed::Accepted),
            now_ms: Box::new(|| 0),
            next_collection_seq: {
                let mut sequence = 0;
                Box::new(move || {
                    sequence += 1;
                    sequence
                })
            },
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

    pub(crate) fn publish_arrival(&mut self) {
        publish(self.published, self.events, self.arrival);
    }

    /// Publishes a reshaped result as the boundary's own arrival, before
    /// routing resumes.
    pub(crate) fn synthesize_result(&mut self, result: ResultArrival) -> String {
        super::synthesize(self.arrival_seq, self.published, self.events, result)
    }
}
