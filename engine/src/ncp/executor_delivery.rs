//! Private directed delivery on the config executor's owned stdio.
use std::num::NonZeroU64;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[cfg(feature = "embedded-lua")]
use super::{connection::admit_frame, executor_append::UnknownReason};
use super::{connection::AdmissionError, executor_append::executor_line};

pub(super) const DELIVER: &str = "engine.executor.deliver";
pub(super) const DELIVERY_OUTCOME: &str = "engine.executor.delivery_outcome";

#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DirectedDelivery {
    Single {
        payload: String,
    },
    Batch {
        payloads: Vec<String>,
    },
    Registered {
        settlement: SettlementScope,
        payload: String,
    },
    /// A drain registration on the target's connection with nothing sent yet.
    Watch {
        settlement: SettlementScope,
    },
    Retire {
        id: SettlementId,
    },
}

impl DirectedDelivery {
    #[cfg(feature = "embedded-lua")]
    pub(crate) fn normalize(&mut self) -> Result<(), AdmissionError> {
        let payloads = match self {
            Self::Single { payload } | Self::Registered { payload, .. } => {
                std::slice::from_mut(payload)
            }
            Self::Retire { .. } | Self::Watch { .. } => return Ok(()),
            Self::Batch { payloads } => payloads.as_mut_slice(),
        };
        for payload in payloads {
            *payload = admit_frame(std::mem::take(payload))?;
        }
        Ok(())
    }
}

/// A Lua-declared expectation for one reply on the delivery's connection.
/// The broker binds the connection at enqueue and compares only the exact
/// JSON-pointer predicates; it knows no plugin names or message kinds.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettlementScope {
    /// The Lua actor that settles a captured reply.
    pub owner: PluginName,
    pub id: SettlementId,
    pub matches: Vec<Predicate>,
    /// Whether a reply captured after cutoff is handed to Lua for settlement.
    #[serde(default)]
    pub drain: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SettlementId(String);

/// Exact match of one value in the reply body; nothing else is interpreted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Predicate {
    pub pointer: String,
    pub value: Value,
}

const MAX_PREDICATES: usize = 16;

impl SettlementScope {
    pub(super) fn valid(&self) -> bool {
        !self.id.0.is_empty()
            && self.id.0.len() <= 16 * 1024
            && !self.matches.is_empty()
            && self.matches.len() <= MAX_PREDICATES
            && self
                .matches
                .iter()
                .all(|p| p.pointer.starts_with('/') && p.pointer.len() <= 1024)
    }

    /// Whether `body` (the reply's event body) satisfies every predicate.
    pub(super) fn matches(&self, body: &Value) -> bool {
        self.matches
            .iter()
            .all(|p| body.pointer(&p.pointer) == Some(&p.value))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeliveryRequest {
    pub request_id: NonZeroU64,
    pub target: String,
    pub delivery: DirectedDelivery,
}

impl DeliveryRequest {
    #[cfg(feature = "embedded-lua")]
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), DELIVER.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("target".into(), self.target.as_str().into()),
            ("delivery".into(), serde_json::json!(&self.delivery)),
        ]);
        executor_line(PluginOutgoing::event(body).to_line())
    }

    pub(super) fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != DELIVER {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DeliveryAdmission {
    // Admission to the existing writer queue, not proof of peer consumption.
    Delivered,
    NotAdmitted { error: AdmissionError },
    InvalidRequest,
    ReplayIncomplete,
}

#[cfg(feature = "embedded-lua")]
pub(crate) enum DeliveryOutcome {
    Admission(DeliveryAdmission),
    Unknown(UnknownReason),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeliveryResponse {
    pub request_id: NonZeroU64,
    pub admission: DeliveryAdmission,
}

impl DeliveryResponse {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), DELIVERY_OUTCOME.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("admission".into(), serde_json::json!(&self.admission)),
        ]);
        executor_line(Envelope::event(PluginName::engine(), Timestamp::now(), body).to_line())
    }

    #[cfg(feature = "embedded-lua")]
    pub(super) fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut body) = envelope.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != DELIVERY_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}

/// The event body of a peer line, for predicate matching.
pub(super) fn peer_event_body(line: &str) -> Option<Map<String, Value>> {
    match PluginOutgoing::parse_line(line).ok()?.body {
        Body::Event(body) => Some(body),
        _ => None,
    }
}

pub(super) const ACTION_SETTLE: &str = "engine.executor.action_settle";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionSettlement {
    pub shutdown_id: NonZeroU64,
    pub subject: DrainSubject,
    pub record: bool,
    /// For a captured settlement: a row Lua authors as one of its own actors.
    /// Absent with `record`, the captured peer line is appended verbatim.
    #[serde(default)]
    pub row: Option<String>,
    /// Instead of recording the captured reply, deliver this to a watch.
    #[serde(default)]
    pub forward: Option<Forward>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forward {
    pub watch: SettlementId,
    pub payload: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DrainSubject {
    Settlement(SettlementId),
    ReceiptConsumed(NonZeroU64),
    /// Sessions' own end row (in `row`) after the offered prefix.
    SessionEnd {
        after: usize,
    },
}

pub(super) const ACTION_DRAIN: &str = "engine.executor.action_drain";

#[derive(Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ActionDrainFrame {
    /// A reply captured on a registered connection, verbatim.
    Captured {
        owner: PluginName,
        id: SettlementId,
        peer: PluginName,
        line: String,
    },
    FinalizeSession {
        request_id: NonZeroU64,
        through: usize,
        after: usize,
    },
    End {
        request_id: NonZeroU64,
        through: usize,
    },
}

impl ActionDrainFrame {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), ACTION_DRAIN.into()),
            ("drain".into(), serde_json::json!(self)),
        ]);
        executor_line(Envelope::event(PluginName::engine(), Timestamp::now(), body).to_line())
    }

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn decode(line: &str) -> Option<Self> {
        let env = Envelope::parse_line(line).ok()?;
        let Body::Event(mut body) = env.body else {
            return None;
        };
        if env.from != PluginName::engine()
            || body.remove("kind")?.as_str()? != ACTION_DRAIN
            || body.len() != 1
        {
            return None;
        }
        serde_json::from_value(body.remove("drain")?).ok()
    }
}
