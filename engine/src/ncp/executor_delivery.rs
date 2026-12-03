//! Private directed delivery on the config executor's owned stdio.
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
}

impl DirectedDelivery {
    pub(crate) fn normalize(&mut self) -> Result<(), AdmissionError> {
        let payloads = match self {
            Self::Single { payload } => std::slice::from_mut(payload),
            Self::Batch { payloads } => payloads.as_mut_slice(),
        };
        for payload in payloads {
            *payload = admit_frame(std::mem::take(payload))?;
        }
        Ok(())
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
