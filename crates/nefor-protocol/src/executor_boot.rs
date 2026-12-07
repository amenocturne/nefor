//! One-time, connection-scoped startup exchange. Neither frame is a log row.
use std::num::NonZeroU64;

use crate::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::event_log::LogEntry;

use crate::{executor_append::executor_line, frame::AdmissionError};

pub const SEED_LOG: &str = "engine.executor.seed_log";
pub const SEED_OUTCOME: &str = "engine.executor.seed_outcome";

/// One frame of a seed. A seed larger than one line spans several frames,
/// each its own request; `more` says another frame follows. The broker
/// installs the rows only when the last frame arrives, so the seed is still
/// one opening of an empty log.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedRequest {
    pub request_id: NonZeroU64,
    pub rows: Vec<LogEntry>,
    pub more: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum SeedOutcome {
    /// A frame with `more` was taken; `received` rows are held so far.
    Continued {
        received: usize,
    },
    Seeded {
        through: usize,
    },
    Unavailable,
}

/// Bytes a seed frame adds around its rows, with room for the request id.
pub const SEED_FRAME_OVERHEAD: usize = 256;

impl SeedRequest {
    /// Split rows into seed frames, each within `limit` bytes once encoded.
    /// A single row that alone exceeds the limit still gets a frame, which
    /// the line limit then refuses with its own error.
    pub fn frames(rows: Vec<LogEntry>, limit: usize) -> Vec<Vec<LogEntry>> {
        let budget = limit.saturating_sub(SEED_FRAME_OVERHEAD);
        let mut frames = vec![Vec::new()];
        let mut bytes = 0;
        for row in rows {
            // The comma between rows is counted with each row.
            let size = serde_json::to_string(&row).map_or(0, |encoded| encoded.len()) + 1;
            let current = frames.last_mut().expect("frames is never empty");
            if !current.is_empty() && bytes + size > budget {
                frames.push(Vec::new());
                bytes = 0;
            }
            frames.last_mut().expect("frames is never empty").push(row);
            bytes += size;
        }
        frames
    }
}

pub const SEED_UNAVAILABLE: &str = "cannot seed a nonempty log";

// A seed carries a whole session, so it is encoded and decoded straight
// from and into its rows, never through a `serde_json::Value` copy.
#[derive(Serialize)]
struct SeedLine<'a> {
    #[serde(rename = "type")]
    message: &'static str,
    body: SeedBody<'a>,
}

#[derive(Serialize)]
struct SeedBody<'a> {
    kind: &'static str,
    request_id: NonZeroU64,
    rows: &'a [LogEntry],
    more: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedLineIn {
    #[serde(rename = "type")]
    message: String,
    body: SeedBodyIn,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedBodyIn {
    kind: String,
    request_id: NonZeroU64,
    rows: Vec<LogEntry>,
    more: bool,
}

impl SeedRequest {
    pub fn encode(&self) -> Result<String, AdmissionError> {
        let line = SeedLine {
            message: "event",
            body: SeedBody {
                kind: SEED_LOG,
                request_id: self.request_id,
                rows: &self.rows,
                more: self.more,
            },
        };
        executor_line(serde_json::to_string(&line).unwrap_or_else(|_| String::from("{}")))
    }

    pub fn decode(line: &str) -> Option<Self> {
        let parsed: SeedLineIn = serde_json::from_str(line).ok()?;
        (parsed.message == "event" && parsed.body.kind == SEED_LOG).then_some(Self {
            request_id: parsed.body.request_id,
            rows: parsed.body.rows,
            more: parsed.body.more,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedReceipt {
    pub request_id: NonZeroU64,
    pub outcome: SeedOutcome,
}

impl SeedReceipt {
    pub fn encode(&self) -> String {
        let mut frame = body(SEED_OUTCOME);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("outcome".into(), serde_json::json!(&self.outcome));
        Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut frame) = envelope.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != SEED_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

pub const REGISTER_PEER: &str = "engine.executor.register_peer";
pub const REGISTER_OUTCOME: &str = "engine.executor.register_outcome";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    pub request_id: NonZeroU64,
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub foreground: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegisterOutcome {
    Registered,
    Refused { reason: String },
}

impl RegisterRequest {
    pub fn encode(&self) -> Result<String, AdmissionError> {
        let mut frame = body(REGISTER_PEER);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("name".into(), self.name.as_str().into());
        frame.insert("command".into(), serde_json::json!(&self.command));
        if self.foreground {
            frame.insert("foreground".into(), true.into());
        }
        executor_line(PluginOutgoing::event(frame).to_line())
    }

    pub fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut frame) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != REGISTER_PEER {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterReceipt {
    pub request_id: NonZeroU64,
    pub outcome: RegisterOutcome,
}

impl RegisterReceipt {
    pub fn encode(&self) -> String {
        let mut frame = body(REGISTER_OUTCOME);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("outcome".into(), serde_json::json!(&self.outcome));
        Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut frame) = envelope.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != REGISTER_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

pub const LOCAL_SPAWN: &str = "engine.executor.local_spawn";
pub const LOCAL_SPAWN_ACK: &str = "engine.executor.local_spawn_ack";

// The request carries no command or child identity. The broker only latches
// uncertainty before the executor is allowed to create a local process.
pub fn encode_local_spawn(id: NonZeroU64) -> Result<String, AdmissionError> {
    let mut frame = body(LOCAL_SPAWN);
    frame.insert("request_id".into(), id.get().into());
    executor_line(PluginOutgoing::event(frame).to_line())
}

pub fn decode_local_spawn(line: &str) -> Option<NonZeroU64> {
    let Body::Event(frame) = PluginOutgoing::parse_line(line).ok()?.body else {
        return None;
    };
    control_id(frame, LOCAL_SPAWN)
}

pub fn local_spawn_ack(id: NonZeroU64) -> String {
    let mut frame = body(LOCAL_SPAWN_ACK);
    frame.insert("request_id".into(), id.get().into());
    Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
}

pub fn decode_local_spawn_ack(line: &str) -> Option<NonZeroU64> {
    let env = Envelope::parse_line(line).ok()?;
    if env.from != PluginName::engine() {
        return None;
    }
    let Body::Event(frame) = env.body else {
        return None;
    };
    control_id(frame, LOCAL_SPAWN_ACK)
}

fn control_id(frame: Map<String, Value>, kind: &str) -> Option<NonZeroU64> {
    if frame.len() != 2 || frame.get("kind")?.as_str()? != kind {
        return None;
    }
    NonZeroU64::new(frame.get("request_id")?.as_u64()?)
}

pub const LOG_TAIL: &str = "engine.executor.log_tail";
pub const LOG_TAIL_RECEIPT: &str = "engine.executor.log_tail_receipt";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogTailRequest {
    pub request_id: NonZeroU64,
}

impl LogTailRequest {
    pub fn encode(&self) -> Result<String, AdmissionError> {
        let mut frame = body(LOG_TAIL);
        frame.insert("request_id".into(), self.request_id.get().into());
        executor_line(PluginOutgoing::event(frame).to_line())
    }

    pub fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut frame) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != LOG_TAIL {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogTailReceipt {
    pub request_id: NonZeroU64,
    pub through: usize,
}

impl LogTailReceipt {
    pub fn encode(&self) -> String {
        let mut frame = body(LOG_TAIL_RECEIPT);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("through".into(), self.through.into());
        Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut frame) = envelope.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != LOG_TAIL_RECEIPT {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

pub const LOG_TAIL_OUTCOME: &str = "engine.executor.log_tail_outcome";

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum LogTailAdmission {
    Attached { through: usize },
    ReplayIncomplete,
    InvalidRequest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogTailOutcome {
    pub request_id: NonZeroU64,
    pub admission: LogTailAdmission,
}

impl LogTailOutcome {
    pub fn encode(&self) -> Result<String, AdmissionError> {
        let mut frame = body(LOG_TAIL_OUTCOME);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("admission".into(), serde_json::json!(&self.admission));
        executor_line(Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line())
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut frame) = envelope.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != LOG_TAIL_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

pub const BOOT_READY: &str = "engine.executor.boot_ready";
pub const BOOT_ACCEPTED: &str = "engine.executor.boot_accepted";

fn body(kind: &str) -> Map<String, Value> {
    Map::from_iter([("kind".into(), kind.into())])
}

fn matches(body: Body, kind: &str) -> bool {
    matches!(body, Body::Event(b) if b.len() == 1 && b.get("kind").and_then(Value::as_str) == Some(kind))
}

pub fn ready_line() -> String {
    PluginOutgoing::event(body(BOOT_READY)).to_line()
}

pub fn is_ready(line: &str) -> bool {
    PluginOutgoing::parse_line(line).is_ok_and(|msg| matches(msg.body, BOOT_READY))
}

pub fn accepted_line() -> String {
    Envelope::event(PluginName::engine(), Timestamp::now(), body(BOOT_ACCEPTED)).to_line()
}

pub fn is_accepted(line: &str) -> bool {
    Envelope::parse_line(line)
        .is_ok_and(|msg| msg.from == PluginName::engine() && matches(msg.body, BOOT_ACCEPTED))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_log::Origin;

    fn row(payload: &str) -> LogEntry {
        LogEntry {
            ts: Timestamp::now().to_iso8601(),
            origin: Origin::Step,
            historical: false,
            target: None,
            payload: payload.into(),
        }
    }

    #[test]
    fn seed_frames_stay_within_the_limit_and_keep_row_order() {
        let rows: Vec<_> = (0..10)
            .map(|i| row(&format!("{i}{}", "x".repeat(900))))
            .collect();
        let limit = 3000;
        let frames = SeedRequest::frames(rows, limit);
        assert!(frames.len() > 1);
        let mut order = Vec::new();
        for (index, rows) in frames.into_iter().enumerate() {
            order.extend(rows.iter().map(|row| row.payload.as_bytes()[0]));
            let line = SeedRequest {
                request_id: NonZeroU64::MIN,
                rows,
                more: true,
            }
            .encode()
            .unwrap();
            assert!(line.len() <= limit, "frame {index} is {} bytes", line.len());
            let decoded = SeedRequest::decode(&line).unwrap();
            assert!(decoded.more);
        }
        assert_eq!(order, b"0123456789");
        assert_eq!(SeedRequest::frames(Vec::new(), limit).len(), 1);
    }
}
