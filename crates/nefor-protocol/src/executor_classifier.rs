//! Private, non-journaled classifier control frames.
use serde::{Deserialize, Serialize};
use {
    crate::frame::{admit_frame, AdmissionError},
    serde_json::json,
    std::num::NonZeroU64,
};

pub const CLASSIFY: &str = "engine.executor.classify";
pub const CANCEL: &str = "engine.executor.classify_cancel";
pub const OUTCOME: &str = "engine.executor.classify_outcome";
pub const MAX_INPUT: usize = 1024 * 1024;
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Safe,
    Unsure,
    Denied,
    Unavailable { detail: String },
}

impl Outcome {
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self::Unavailable {
            detail: detail.into(),
        }
    }
}

/// `budget_ms` is the config's limit for one classification; the engine holds none.
pub fn classify(
    id: NonZeroU64,
    argv: Vec<String>,
    budget_ms: u64,
    stdin: Vec<u8>,
) -> Result<String, AdmissionError> {
    encode(json!({
        "kind": CLASSIFY, "request_id": id, "argv": argv, "budget_ms": budget_ms, "stdin": stdin,
    }))
}

pub fn cancel(id: NonZeroU64, target: NonZeroU64) -> Result<String, AdmissionError> {
    encode(json!({"kind": CANCEL, "request_id": id, "classification_id": target}))
}

fn encode(body: serde_json::Value) -> Result<String, AdmissionError> {
    let mut line = admit_frame(json!({"type":"event", "body":body}).to_string())?;
    line.push('\n');
    Ok(line)
}

pub fn decode(line: &str) -> Option<(NonZeroU64, Outcome)> {
    let envelope: serde_json::Value = serde_json::from_str(line).ok()?;
    if envelope["type"] != "event"
        || envelope["from"] != "engine"
        || envelope["body"]["kind"] != OUTCOME
    {
        return None;
    }
    let mut body = envelope.get("body")?.as_object()?.clone();
    if body.len() != 3 {
        return None;
    }
    Some((
        NonZeroU64::new(body.remove("request_id")?.as_u64()?)?,
        serde_json::from_value(body.remove("outcome")?).ok()?,
    ))
}
