//! Wire codec for owned executor appends: request frames, broker receipts and
//! drain ranges. Only the broker assigns an authoritative log position.

use std::num::NonZeroU64;

use crate::{Body, Envelope, PluginName, PluginOutgoing};
use serde_json::{Map, Value};

use crate::event_log::{LogEntry, Origin};
use crate::executor_delivery::{ActionSettlement, ACTION_SETTLE};
use crate::frame::{admit_frame, AdmissionError};

pub const EXECUTOR_APPEND_OUTCOME: &str = "engine.executor.append_outcome";

#[derive(Debug, PartialEq, Eq)]
pub enum AppendOutcome {
    /// A one-based position in the broker's in-memory log, not a dispatch or
    /// persistence acknowledgement.
    ActionRecorded(DrainRange),
    DrainReceiptConsumed,
    /// A captured reply's payload was delivered to its watch, not recorded.
    Forwarded,
    Rejected(String),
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
        let rows = (after..through)
            .zip(slice)
            .map(|(offset, entry)| {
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
    row.target.is_none() && row.origin == Origin::Plugin(PluginName::engine())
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

pub fn encode_settlement(
    id: NonZeroU64,
    settlement: ActionSettlement,
) -> Result<String, AdmissionError> {
    let body = Map::from_iter([
        ("kind".into(), ACTION_SETTLE.into()),
        ("request_id".into(), id.get().into()),
        ("settlement".into(), serde_json::json!(settlement)),
    ]);
    let mut line = admit_frame(PluginOutgoing::event(body).to_line())?;
    line.push('\n');
    Ok(line)
}

pub fn decode_settlement(line: &str, id: NonZeroU64) -> Option<AppendOutcome> {
    let envelope = Envelope::parse_line(line).ok()?;
    let Body::Event(body) = envelope.body else {
        return None;
    };
    if envelope.from != PluginName::engine()
        || body.get("request_id")?.as_u64()? != id.get()
        || body.len() != 3
        || body.get("kind")?.as_str()? != EXECUTOR_APPEND_OUTCOME
    {
        return None;
    }
    let outcome = body.get("outcome")?.as_object()?;
    if outcome.len() == 1 && outcome.get("kind")?.as_str()? == "drain_receipt_consumed" {
        return Some(AppendOutcome::DrainReceiptConsumed);
    }
    if outcome.len() == 1 && outcome.get("kind")?.as_str()? == "forwarded" {
        return Some(AppendOutcome::Forwarded);
    }
    if outcome.len() == 2 && outcome.get("kind")?.as_str()? == "action_recorded" {
        let range = serde_json::from_value(outcome.get("range")?.clone()).ok()?;
        return Some(AppendOutcome::ActionRecorded(range));
    }
    if outcome.len() != 2 {
        return None;
    }
    match outcome.get("kind")?.as_str()? {
        "rejected" => Some(AppendOutcome::Rejected(
            outcome.get("reason")?.as_str()?.to_owned(),
        )),
        _ => None,
    }
}
