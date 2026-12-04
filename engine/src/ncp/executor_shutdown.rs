//! Private runtime shutdown request. Authority comes from the owned stdio connection.
use std::num::NonZeroU64;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{connection::AdmissionError, executor_append::executor_line};

pub(super) const SHUTDOWN: &str = "engine.executor.shutdown";
pub(super) const SHUTDOWN_OUTCOME: &str = "engine.executor.shutdown_outcome";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShutdownRequest {
    pub request_id: NonZeroU64,
    pub code: i32,
    pub reason: String,
    pub grace_ms: u64,
}

impl ShutdownRequest {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), SHUTDOWN.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("code".into(), self.code.into()),
            ("reason".into(), json!(&self.reason)),
            ("grace_ms".into(), self.grace_ms.into()),
        ]);
        executor_line(PluginOutgoing::event(body).to_line())
    }

    pub(super) fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != SHUTDOWN {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShutdownAdmission {
    Accepted,
    AcceptedDrainingActions,
    InvalidRequest,
    ReplayIncomplete,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShutdownResponse {
    pub request_id: NonZeroU64,
    pub admission: ShutdownAdmission,
}

impl ShutdownResponse {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), SHUTDOWN_OUTCOME.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("admission".into(), json!(self.admission)),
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
        if body.remove("kind")?.as_str()? != SHUTDOWN_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}

pub(super) const SHUTDOWN_FINISHED: &str = "engine.executor.shutdown_finished";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShutdownFinished {
    pub request_id: NonZeroU64,
}

impl ShutdownFinished {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let body = Map::from_iter([
            ("kind".into(), SHUTDOWN_FINISHED.into()),
            ("request_id".into(), self.request_id.get().into()),
        ]);
        executor_line(PluginOutgoing::event(body).to_line())
    }

    pub(super) fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != SHUTDOWN_FINISHED {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}
