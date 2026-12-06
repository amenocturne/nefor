//! Wire codec for owned executor appends: request frames, broker receipts and
//! drain ranges. Only the broker assigns an authoritative log position.

use std::num::NonZeroU64;

use crate::{Body, Envelope, PluginName, PluginOutgoing};
use serde_json::{Map, Value};

use crate::event_log::{LogEntry, Origin};
use crate::executor_delivery::{ActionSettlement, ACTION_SETTLE};
use crate::frame::{admit_frame, AdmissionError, MAX_LINE_BYTES};

pub const EXECUTOR_APPEND: &str = "engine.executor.append";
pub const EXECUTOR_APPEND_OUTCOME: &str = "engine.executor.append_outcome";

// A native frame may expand to six JSON bytes per payload byte. Keep the
// wrapper budget private to typed executor stdio, not ordinary peer frames.
pub const MAX_EXECUTOR_LINE_BYTES: usize = 6 * MAX_LINE_BYTES + 4096;

pub fn executor_line(mut line: String) -> Result<String, AdmissionError> {
    line.push('\n');
    if line.len() > MAX_EXECUTOR_LINE_BYTES {
        return Err(AdmissionError::FrameTooLarge {
            bytes: line.len(),
            limit_bytes: MAX_EXECUTOR_LINE_BYTES,
        });
    }
    Ok(line)
}

pub enum AppendOperation {
    Event(Map<String, Value>),
    Raw(RawAppend),
    ActionSettlement(ActionSettlement),
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAppend {
    pub payload: String,
    pub target: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppendOutcome {
    /// A one-based position in the broker's in-memory log, not a dispatch or
    /// persistence acknowledgement.
    Appended(NonZeroU64),
    ActionRecorded(DrainRange),
    DrainReceiptConsumed,
    /// A captured reply's payload was delivered to its watch, not recorded.
    Forwarded,
    Rejected(String),
    RawRejected(AdmissionError),
    Unknown(UnknownReason),
}

/// Private receipt evidence, not an ordinary delivery or a durability claim.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainRange {
    pub after: usize,
    pub through: NonZeroU64,
    pub rows: Vec<DrainRow>,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainRow {
    pub position: NonZeroU64,
    pub entry: LogEntry,
}

impl DrainRange {
    pub fn from_log(log: &[LogEntry], after: usize, through: usize) -> Option<Self> {
        let slice = log.get(after..through)?;
        let (_, intervening) = slice.split_last()?;
        // A private receipt can bridge internal exit facts, never ordinary work.
        if !intervening.iter().all(is_process_fact) {
            return None;
        }
        let mut budget = MAX_EXECUTOR_LINE_BYTES;
        let rows = (after..through)
            .zip(slice)
            .map(|(offset, entry)| {
                budget = budget.checked_sub(entry.payload.len().checked_add(128)?)?;
                Some(DrainRow {
                    position: NonZeroU64::new(u64::try_from(offset + 1).ok()?)?,
                    entry: entry.clone(),
                })
            })
            .collect::<Option<_>>()?;
        Some(Self {
            after,
            through: NonZeroU64::new(u64::try_from(through).ok()?)?,
            rows,
        })
    }

    pub fn follows(&self, after: usize) -> bool {
        self.after == after
            && self.rows.split_last().is_some_and(|(last, intervening)| {
                last.position == self.through
                    && intervening.iter().all(|row| is_process_fact(&row.entry))
            })
            && self.rows.iter().enumerate().all(|(offset, row)| {
                after
                    .checked_add(offset + 1)
                    .and_then(|n| u64::try_from(n).ok())
                    == Some(row.position.get())
            })
    }
}

pub fn is_process_fact(row: &LogEntry) -> bool {
    !row.historical && row.target.is_none() && row.origin == Origin::Plugin(PluginName::engine())
        && Envelope::parse_line(&row.payload).is_ok_and(|env| {
            env.from == PluginName::engine() && matches!(env.body, Body::Event(body)
                if body.get("kind").and_then(Value::as_str) == Some("engine.plugin_process_terminated"))
        })
}

#[derive(Debug, PartialEq, Eq)]
pub enum UnknownReason {
    Deadline,
    Disconnected,
}

impl UnknownReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Deadline => "deadline",
            Self::Disconnected => "disconnected",
        }
    }
}

pub fn encode_request(id: u64, operation: AppendOperation) -> Result<String, AdmissionError> {
    let mut body = Map::from_iter([
        ("kind".into(), EXECUTOR_APPEND.into()),
        ("request_id".into(), id.into()),
    ]);
    let raw = match operation {
        AppendOperation::Event(event) => {
            body.insert("event".into(), Value::Object(event));
            false
        }
        AppendOperation::Raw(send) => {
            body.insert("raw".into(), serde_json::json!(send));
            true
        }
        AppendOperation::ActionSettlement(settlement) => {
            body.insert("kind".into(), ACTION_SETTLE.into());
            body.insert("settlement".into(), serde_json::json!(settlement));
            false
        }
    };
    let encoded = PluginOutgoing::event(body).to_line();
    if raw {
        executor_line(encoded)
    } else {
        let mut line = admit_frame(encoded)?;
        line.push('\n');
        Ok(line)
    }
}

pub fn decode_receipt(line: &str, id: u64, raw: bool) -> Option<AppendOutcome> {
    decode_outcome(line, id, raw, false)
}

pub fn decode_outcome(line: &str, id: u64, raw: bool, action: bool) -> Option<AppendOutcome> {
    let envelope = Envelope::parse_line(line).ok()?;
    let Body::Event(body) = envelope.body else {
        return None;
    };
    if envelope.from != PluginName::engine()
        || body.get("request_id")?.as_u64()? != id
        || body.len() != 3
        || body.get("kind")?.as_str()? != EXECUTOR_APPEND_OUTCOME
    {
        return None;
    }
    let outcome = body.get("outcome")?.as_object()?;
    if action && outcome.len() == 1 && outcome.get("kind")?.as_str()? == "drain_receipt_consumed" {
        return Some(AppendOutcome::DrainReceiptConsumed);
    }
    if action && outcome.len() == 1 && outcome.get("kind")?.as_str()? == "forwarded" {
        return Some(AppendOutcome::Forwarded);
    }
    if action && outcome.len() == 2 && outcome.get("kind")?.as_str()? == "action_recorded" {
        let range = serde_json::from_value(outcome.get("range")?.clone()).ok()?;
        return Some(AppendOutcome::ActionRecorded(range));
    }
    if outcome.len() != 2 {
        return None;
    }
    match outcome.get("kind")?.as_str()? {
        "appended" if !action => {
            NonZeroU64::new(outcome.get("position")?.as_u64()?).map(AppendOutcome::Appended)
        }
        "raw_rejected" if raw => {
            let error = serde_json::from_value(outcome.get("error")?.clone()).ok()?;
            match error {
                AdmissionError::InvalidFraming | AdmissionError::FrameTooLarge { .. } => {
                    Some(AppendOutcome::RawRejected(error))
                }
                _ => None,
            }
        }
        "rejected" => Some(AppendOutcome::Rejected(
            outcome.get("reason")?.as_str()?.to_owned(),
        )),
        _ => None,
    }
}
