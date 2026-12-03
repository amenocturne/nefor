//! One pending append per owned executor stdio connection. This matcher does
//! not write, wait, dispatch, or retry. The transport drives the deadline even
//! when no traffic arrives, forwards transport loss, and offers each frame in
//! arrival order. Only the broker assigns an authoritative log position.

use std::num::NonZeroU64;
use std::time::Instant;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing};
use serde_json::{Map, Value};

use super::connection::{admit_frame, AdmissionError, ConnectionId};

pub(super) const EXECUTOR_APPEND: &str = "engine.executor.append";
pub(super) const EXECUTOR_APPEND_OUTCOME: &str = "engine.executor.append_outcome";

#[derive(Debug, PartialEq, Eq)]
pub enum AppendOutcome {
    /// A one-based position in the broker's in-memory log, not a dispatch or
    /// persistence acknowledgement.
    Appended(NonZeroU64),
    Rejected(String),
    Unknown(UnknownReason),
}

#[derive(Debug, PartialEq, Eq)]
pub enum UnknownReason {
    Deadline,
    Disconnected,
}

/// These errors are local: no frame was produced and nothing was submitted.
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

#[derive(Debug, Default)]
#[must_use]
pub struct Observation<'a> {
    /// Ordinary NCP traffic, unchanged. Deliver in arrival order, outside of
    /// append settlement (do not reenter Lua while it waits for an outcome).
    pub delivery: Option<&'a str>,
    pub settlement: Option<AppendOutcome>,
}

struct Pending {
    id: u64,
    deadline: Instant,
}

/// Bind once to the locally identified engine stdio connection, never to a
/// name supplied by a peer. Create a fresh matcher for a different connection.
pub struct AppendMatcher {
    connection: ConnectionId,
    last_id: u64,
    pending: Option<Pending>,
    closed: bool,
}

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
        let frame = PluginOutgoing::event(Map::from_iter([
            ("kind".into(), EXECUTOR_APPEND.into()),
            ("request_id".into(), id.into()),
            ("event".into(), Value::Object(event)),
        ]));
        let mut line = admit_frame(frame.to_line())?;
        line.push('\n');
        self.last_id = id;
        self.pending = Some(Pending { id, deadline });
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
            Some(EXECUTOR_APPEND) => {}
            _ => result.delivery = Some(line),
        }
        result
    }

    fn receipt(&self, line: &str) -> Option<AppendOutcome> {
        let pending = self.pending.as_ref()?;
        let envelope = Envelope::parse_line(line).ok()?;
        let Body::Event(body) = envelope.body else {
            return None;
        };
        if envelope.from != PluginName::engine()
            || body.get("request_id")?.as_u64()? != pending.id
            || body.len() != 3
        {
            return None;
        }
        let outcome = body.get("outcome")?.as_object()?;
        if outcome.len() != 2 {
            return None;
        }
        match outcome.get("kind")?.as_str()? {
            "appended" => {
                NonZeroU64::new(outcome.get("position")?.as_u64()?).map(AppendOutcome::Appended)
            }
            "rejected" => Some(AppendOutcome::Rejected(
                outcome.get("reason")?.as_str()?.to_owned(),
            )),
            _ => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
