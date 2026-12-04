//! Matched broker/MAG wire, not a public NCP capability or a bus event.
use std::num::NonZeroU64;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const TERMINAL: &str = "engine.private.prepared_write_terminal";
pub const LIVE_ACCEPTED: &str = "mag.private.prepared_write_accepted";
pub const RECORDED: &str = "mag.private.prepared_write_recorded";

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Deadline(u64);

impl Deadline {
    pub fn after(remaining: Duration) -> Option<Self> {
        let now = monotonic_ns()?;
        Some(Self(
            now.checked_add(remaining.as_nanos().try_into().ok()?)?,
        ))
    }

    pub fn open(self) -> bool {
        monotonic_ns().is_some_and(|now| now < self.0)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn monotonic_ns() -> Option<u64> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let seconds = u64::try_from(time.tv_sec).ok()?;
    let nanos = u64::try_from(time.tv_nsec).ok()?;
    seconds.checked_mul(1_000_000_000)?.checked_add(nanos)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn monotonic_ns() -> Option<u64> {
    None
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Terminal {
    pub sequence: NonZeroU64,
    pub assessment: String,
    pub invocation: Map<String, Value>,
    pub output: String,
    pub deadline: Deadline,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    pub sequence: NonZeroU64,
    pub assessment: String,
    pub diagnostic: Map<String, Value>,
}

/// The normal run-tool slot advanced. This proves neither a completed run
/// nor a journal append, and must not be used as a cutoff record.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveAccepted {
    pub assessment: String,
    pub capability_id: String,
    pub output: String,
}

pub fn body<T: Serialize>(kind: &str, message: T) -> Option<Map<String, Value>> {
    let Value::Object(mut body) = serde_json::to_value(message).ok()? else {
        return None;
    };
    body.insert("kind".into(), kind.into());
    Some(body)
}

impl Terminal {
    pub fn decode(source: &str, body: &Map<String, Value>) -> Option<Self> {
        if source != "engine" || body.get("kind")?.as_str()? != TERMINAL {
            return None;
        }
        let mut body = body.clone();
        body.remove("kind");
        let terminal: Self = serde_json::from_value(Value::Object(body)).ok()?;
        (!terminal.output.is_empty() && terminal.deadline.open()).then_some(terminal)
    }
}
