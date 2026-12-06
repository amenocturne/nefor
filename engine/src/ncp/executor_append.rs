//! One pending append per owned executor stdio connection. This matcher does
//! not write, wait, dispatch, or retry. The transport drives the deadline even
//! when no traffic arrives, forwards transport loss, and offers each frame in
//! arrival order. Only the broker assigns an authoritative log position.

use std::num::NonZeroU64;

use nefor_protocol::{Body, Envelope, PluginName};
use serde_json::{Map, Value};

use super::connection::{AdmissionError, MAX_LINE_BYTES};
use crate::event_log::{LogEntry, Origin};
#[cfg(feature = "embedded-lua")]
use {
    super::connection::{admit_frame, ConnectionId},
    super::executor_delivery::{ActionSettlement, ACTION_SETTLE},
    nefor_protocol::PluginOutgoing,
    std::time::Instant,
};

pub(super) const EXECUTOR_APPEND: &str = "engine.executor.append";
pub(super) const EXECUTOR_APPEND_OUTCOME: &str = "engine.executor.append_outcome";

// A native frame may expand to six JSON bytes per payload byte. Keep the
// wrapper budget private to typed executor stdio, not ordinary peer frames.
pub(super) const MAX_EXECUTOR_LINE_BYTES: usize = 6 * MAX_LINE_BYTES + 4096;

pub(super) fn executor_line(mut line: String) -> Result<String, AdmissionError> {
    line.push('\n');
    if line.len() > MAX_EXECUTOR_LINE_BYTES {
        return Err(AdmissionError::FrameTooLarge {
            bytes: line.len(),
            limit_bytes: MAX_EXECUTOR_LINE_BYTES,
        });
    }
    Ok(line)
}

pub(crate) enum AppendOperation {
    Event(Map<String, Value>),
    Raw(RawAppend),
    #[cfg(feature = "embedded-lua")]
    ActionSettlement(ActionSettlement),
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAppend {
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
    pub(crate) fn from_log(log: &[LogEntry], after: usize, through: usize) -> Option<Self> {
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

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn follows(&self, after: usize) -> bool {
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

pub(super) fn is_process_fact(row: &LogEntry) -> bool {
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
    #[cfg(feature = "embedded-lua")]
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Deadline => "deadline",
            Self::Disconnected => "disconnected",
        }
    }
}

/// These errors are local: no frame was produced and nothing was submitted.
#[cfg(feature = "embedded-lua")]
#[derive(Debug, thiserror::Error)]
pub enum BeginError {
    #[error("an append is already pending")]
    Pending,
    #[error("the executor connection is closed")]
    Closed,
    #[error("the append deadline has already elapsed")]
    Expired,
    #[error("append request IDs exhausted")]
    Exhausted,
    #[error(transparent)]
    InvalidFrame(#[from] AdmissionError),
}

#[cfg(feature = "embedded-lua")]
#[derive(Debug, Default)]
#[must_use]
pub struct Observation<'a> {
    /// Ordinary NCP traffic, unchanged. Deliver in arrival order, outside of
    /// append settlement (do not reenter Lua while it waits for an outcome).
    pub delivery: Option<&'a str>,
    pub settlement: Option<AppendOutcome>,
}

#[cfg(feature = "embedded-lua")]
struct Pending {
    id: u64,
    raw: bool,
    action: bool,
    deadline: Instant,
}

/// Bind once to the locally identified engine stdio connection, never to a
/// name supplied by a peer. Create a fresh matcher for a different connection.
#[cfg(feature = "embedded-lua")]
pub struct AppendMatcher {
    connection: ConnectionId,
    last_id: u64,
    pending: Option<Pending>,
    closed: bool,
}

#[cfg(feature = "embedded-lua")]
impl AppendMatcher {
    pub fn new(connection: ConnectionId) -> Self {
        Self {
            connection,
            last_id: 0,
            pending: None,
            closed: false,
        }
    }

    /// Start one explicit attempt and return its LF-terminated frame once.
    /// The absolute deadline covers submission as well as receipt. A write or
    /// flush success does not settle it. On write failure, or a possibly partial
    /// write at timeout, retire the transport and report disconnect; do not
    /// resume the write on that stream or submit the frame again.
    pub fn begin(
        &mut self,
        event: Map<String, Value>,
        now: Instant,
        deadline: Instant,
    ) -> Result<String, BeginError> {
        self.begin_operation(AppendOperation::Event(event), now, deadline)
    }

    pub(super) fn begin_operation(
        &mut self,
        operation: AppendOperation,
        now: Instant,
        deadline: Instant,
    ) -> Result<String, BeginError> {
        if self.closed {
            return Err(BeginError::Closed);
        }
        if self.pending.is_some() {
            return Err(BeginError::Pending);
        }
        if now >= deadline {
            return Err(BeginError::Expired);
        }
        let id = self.last_id.checked_add(1).ok_or(BeginError::Exhausted)?;
        let raw = matches!(&operation, AppendOperation::Raw(_));
        let action = matches!(&operation, AppendOperation::ActionSettlement(_));
        let line = encode_request(id, operation)?;
        self.last_id = id;
        self.pending = Some(Pending {
            id,
            raw,
            action,
            deadline,
        });
        Ok(line)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|pending| pending.deadline)
    }

    #[must_use]
    pub fn expire(&mut self, now: Instant) -> Option<AppendOutcome> {
        if now >= self.deadline()? {
            self.pending = None;
            return Some(AppendOutcome::Unknown(UnknownReason::Deadline));
        }
        None
    }

    /// EOF and read/write failure are not OS exit observations. Their only
    /// effect here is to close this matcher and settle a pending append once.
    #[must_use]
    pub fn disconnect(&mut self, connection: ConnectionId, now: Instant) -> Option<AppendOutcome> {
        if self.connection != connection {
            return None;
        }
        self.closed = true;
        self.expire(now).or_else(|| {
            self.pending
                .take()
                .map(|_| AppendOutcome::Unknown(UnknownReason::Disconnected))
        })
    }

    pub fn observe<'a>(
        &mut self,
        connection: ConnectionId,
        line: &'a str,
        now: Instant,
    ) -> Observation<'a> {
        let mut result = Observation {
            settlement: self.expire(now),
            delivery: None,
        };
        if self.closed || self.connection != connection {
            return result;
        }
        // Reserve this control kind even if it is not a valid engine receipt.
        // Such frames must not appear in the ordinary delivery stream either.
        let parsed = serde_json::from_str::<Value>(line).ok();
        let kind = parsed
            .as_ref()
            .and_then(|env| env.get("body"))
            .and_then(|body| body.get("kind"))
            .and_then(Value::as_str);
        match kind {
            Some(EXECUTOR_APPEND_OUTCOME) => {
                if let Some(outcome) = self.receipt(line) {
                    self.pending = None;
                    result.settlement = Some(outcome);
                }
            }
            Some(EXECUTOR_APPEND | ACTION_SETTLE) => {}
            _ => result.delivery = Some(line),
        }
        result
    }

    fn receipt(&self, line: &str) -> Option<AppendOutcome> {
        let pending = self.pending.as_ref()?;
        decode_outcome(line, pending.id, pending.raw, pending.action)
    }
}

#[cfg(feature = "embedded-lua")]
pub(crate) fn encode_request(
    id: u64,
    operation: AppendOperation,
) -> Result<String, AdmissionError> {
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

#[cfg(feature = "embedded-lua")]
pub(super) fn decode_receipt(line: &str, id: u64, raw: bool) -> Option<AppendOutcome> {
    decode_outcome(line, id, raw, false)
}

#[cfg(feature = "embedded-lua")]
fn decode_outcome(line: &str, id: u64, raw: bool, action: bool) -> Option<AppendOutcome> {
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

#[cfg(all(test, unix))]
mod tests;
