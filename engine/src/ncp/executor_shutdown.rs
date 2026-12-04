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
    #[serde(default)]
    pub finalize_session: bool,
}

impl ShutdownRequest {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let mut body = Map::from_iter([
            ("kind".into(), SHUTDOWN.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("code".into(), self.code.into()),
            ("reason".into(), json!(&self.reason)),
            ("grace_ms".into(), self.grace_ms.into()),
        ]);
        if self.finalize_session {
            body.insert("finalize_session".into(), true.into());
        }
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionOpening {
    pub session_id: uuid::Uuid,
    pub producer_id: uuid::Uuid,
    pub writer_opening_id: uuid::Uuid,
}

impl SessionOpening {
    pub(super) fn in_prefix(
        &self,
        prefix: &[crate::event_log::LogEntry],
        deadline: std::time::Instant,
    ) -> bool {
        let session = json!(self.session_id);
        let producer = json!(self.producer_id);
        let opening = json!(self.writer_opening_id);
        for row in prefix.iter().rev() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            if row.historical
                || row.origin != crate::event_log::Origin::Step
                || row.target.is_some()
            {
                continue;
            }
            if !row.payload.contains("sessions.session_") {
                continue;
            }
            let Ok(env) = Envelope::parse_line(&row.payload) else {
                continue;
            };
            if env.from.as_str() != "sessions" {
                continue;
            }
            let Body::Event(body) = env.body else {
                continue;
            };
            if body.get("producer_id") != Some(&producer) {
                continue;
            }
            match body.get("kind").and_then(Value::as_str) {
                Some("sessions.session_end") => return false,
                Some("sessions.session_start") => {
                    return body.get("session_id") == Some(&session)
                        && body.get("writer_opening_id") == Some(&opening)
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn end_body(&self) -> Map<String, Value> {
        Map::from_iter([
            ("kind".into(), "sessions.session_end".into()),
            ("session_id".into(), json!(self.session_id)),
            ("producer_id".into(), json!(self.producer_id)),
        ])
    }

    pub(crate) fn matches_end(&self, row: &crate::event_log::LogEntry) -> bool {
        !row.historical
            && row.target.is_none()
            && row.origin == crate::event_log::Origin::Step
            && Envelope::parse_line(&row.payload).is_ok_and(|env| {
                env.from.as_str() == "sessions"
                    && matches!(env.body, Body::Event(body) if body == self.end_body())
            })
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionEndSynced {
    pub position: NonZeroU64,
    pub opening: SessionOpening,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShutdownFinished {
    pub request_id: NonZeroU64,
    pub session_end_synced: Option<SessionEndSynced>,
    pub no_session_journal_after: Option<usize>,
}

impl ShutdownFinished {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        let mut body = Map::from_iter([
            ("kind".into(), SHUTDOWN_FINISHED.into()),
            ("request_id".into(), self.request_id.get().into()),
        ]);
        if let Some(synced) = &self.session_end_synced {
            body.insert("session_end_synced".into(), json!(synced));
        }
        if let Some(after) = self.no_session_journal_after {
            body.insert("no_session_journal_after".into(), json!(after));
        }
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
