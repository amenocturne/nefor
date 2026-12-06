//! Private, non-journaled classifier control frames.
use serde::{Deserialize, Serialize};
#[cfg(feature = "embedded-lua")]
use {
    super::connection::{admit_frame, AdmissionError},
    serde_json::json,
    std::num::NonZeroU64,
};

pub(crate) const CLASSIFY: &str = "engine.executor.classify";
pub(crate) const CANCEL: &str = "engine.executor.classify_cancel";
pub(crate) const OUTCOME: &str = "engine.executor.classify_outcome";
pub(crate) const MAX_INPUT: usize = 1024 * 1024;
#[derive(Deserialize, Serialize)]
pub(crate) enum Policy {
    ReadOnly,
    Default,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Outcome {
    Safe,
    Unsure,
    Denied,
    Unavailable { detail: String },
}

impl Outcome {
    pub(crate) fn unavailable(detail: impl Into<String>) -> Self {
        Self::Unavailable {
            detail: detail.into(),
        }
    }
}

#[cfg(feature = "embedded-lua")]
pub(super) fn classify(
    id: NonZeroU64,
    policy: Policy,
    stdin: Vec<u8>,
) -> Result<String, AdmissionError> {
    encode(json!({"kind": CLASSIFY, "request_id": id, "policy": policy, "stdin": stdin}))
}

#[cfg(feature = "embedded-lua")]
pub(super) fn cancel(id: NonZeroU64, target: NonZeroU64) -> Result<String, AdmissionError> {
    encode(json!({"kind": CANCEL, "request_id": id, "classification_id": target}))
}

#[cfg(feature = "embedded-lua")]
fn encode(body: serde_json::Value) -> Result<String, AdmissionError> {
    let mut line = admit_frame(json!({"type":"event", "body":body}).to_string())?;
    line.push('\n');
    Ok(line)
}

#[cfg(feature = "embedded-lua")]
pub(super) fn decode(line: &str) -> Option<(NonZeroU64, Outcome)> {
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
