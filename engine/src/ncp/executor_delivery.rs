//! Private directed delivery on the config executor's owned stdio.
pub(super) mod prepared;

use std::num::NonZeroU64;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    connection::{admit_frame, AdmissionError},
    executor_append::{executor_line, UnknownReason},
};

pub(super) const DELIVER: &str = "engine.executor.deliver";
pub(super) const DELIVERY_OUTCOME: &str = "engine.executor.delivery_outcome";

#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DirectedDelivery {
    Single { payload: String },
    Batch { payloads: Vec<String> },
    Action { scope: ActionScope, payload: String },
    RetireAction { scope: ActionScope },
    PrepareWrite { prepare: prepared::PrepareWrite },
    DiscardWrite { assessment: prepared::AssessmentId },
    PreparedWrite { execute: prepared::PreparedExecute },
}

impl DirectedDelivery {
    pub(crate) fn normalize(&mut self) -> Result<(), AdmissionError> {
        let payloads = match self {
            Self::Single { payload } | Self::Action { payload, .. } => {
                std::slice::from_mut(payload)
            }
            Self::RetireAction { .. }
            | Self::PrepareWrite { .. }
            | Self::DiscardWrite { .. }
            | Self::PreparedWrite { .. } => return Ok(()),
            Self::Batch { payloads } => payloads.as_mut_slice(),
        };
        for payload in payloads {
            *payload = admit_frame(std::mem::take(payload))?;
        }
        Ok(())
    }
}

/// The accepting actor's scope. Neither this control nor the native payload
/// supplies a connection identity; the broker binds it at enqueue.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionScope {
    pub actor: PluginName,
    pub caller: PluginName,
    pub action_id: ActionId,
    pub native_id: NativeActionId,
    #[serde(default)]
    pub drain_terminal: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ActionId(String);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct NativeActionId(String);

impl ActionScope {
    pub(super) fn invocation_sequence(
        &self,
        target: &PluginName,
        payload: &str,
    ) -> Option<NonZeroU64> {
        let Envelope {
            body: Body::Event(body),
            ..
        } = Envelope::parse_line(payload).ok()?
        else {
            return None;
        };
        if self.action_id.0.is_empty()
            || self.action_id.0.len() > 16 * 1024
            || body.get("kind")?.as_str()? != format!("{target}.capability.invoke")
            || body.get("id")?.as_str()? != self.native_id.0
        {
            return None;
        }
        self.native_id.sequence()
    }
}

impl NativeActionId {
    pub(super) fn sequence(&self) -> Option<NonZeroU64> {
        let suffix = self.0.strip_prefix("native-action-")?;
        let sequence: NonZeroU64 = suffix.parse().ok()?;
        (sequence.to_string() == suffix).then_some(sequence)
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

// A native terminal carries only its native ID and outcome. All other
// correlation is recovered from the broker's enqueue registration.
#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum TerminalOutcome {
    Output(Output),
    Error(Failure),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Output {
    output: Value,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Failure {
    error: String,
}

pub(super) fn decode_native_terminal(line: &str) -> Option<(NonZeroU64, TerminalOutcome)> {
    let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
        return None;
    };
    if body.remove("kind")?.as_str()? != "capability.result" {
        return None;
    }
    let id: NativeActionId = serde_json::from_value(body.remove("id")?).ok()?;
    Some((
        id.sequence()?,
        serde_json::from_value(Value::Object(body)).ok()?,
    ))
}

pub(super) const ACTION_SETTLE: &str = "engine.executor.action_settle";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionSettlement {
    pub shutdown_id: NonZeroU64,
    pub subject: DrainSubject,
    pub record: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DrainSubject {
    Action(NativeActionId),
    PreparedWrite(NonZeroU64),
    ReceiptConsumed(NonZeroU64),
    SessionEnd {
        after: usize,
        opening: super::executor_shutdown::SessionOpening,
        body: Map<String, Value>,
    },
}

pub(super) struct VerifiedTerminal {
    pub scope: ActionScope,

    pub outcome: TerminalOutcome,
}

impl VerifiedTerminal {
    pub(super) fn result(self, ts: Timestamp) -> String {
        let mut body = Map::from_iter([
            ("kind".into(), "action.result".into()),
            ("id".into(), self.scope.action_id.0.into()),
            ("caller".into(), self.scope.caller.as_str().into()),
        ]);
        match self.outcome {
            TerminalOutcome::Output(output) => body.insert("output".into(), output.output),
            TerminalOutcome::Error(failure) => body.insert("error".into(), failure.error.into()),
        };
        Envelope::event(self.scope.actor, ts, body).to_line()
    }
}

pub(super) const ACTION_DRAIN: &str = "engine.executor.action_drain";

#[derive(Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ActionDrainFrame {
    Terminal {
        scope: ActionScope,
        peer: PluginName,
        outcome: TerminalOutcome,
    },
    PreparedWrite {
        sequence: NonZeroU64,
        session_id: String,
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
