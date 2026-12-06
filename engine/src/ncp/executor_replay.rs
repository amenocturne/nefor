//! Private ordered log stream on the explicitly declared executor's NCP stdio.
//! Positions refer to the broker's existing log; frames are not log entries.

use std::num::NonZeroUsize;

#[cfg(feature = "embedded-lua")]
use nefor_protocol::Body;
use nefor_protocol::{Envelope, PluginName, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Map;

use crate::event_log::LogEntry;

use super::{connection::AdmissionError, executor_append::executor_line};

pub(crate) const EXECUTOR_LOG: &str = "engine.executor.log";
pub(super) const PEER_INPUT: &str = "engine.executor.peer_input";

/// Live ingress, not a row. `through` is the canonical log tail at admission.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeerInput {
    pub(crate) source: PluginName,
    pub(crate) through: usize,
    pub(crate) lines: Vec<String>,
}

impl PeerInput {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        executor_line(
            Envelope::event(
                PluginName::engine(),
                Timestamp::now(),
                Map::from_iter([
                    ("kind".into(), PEER_INPUT.into()),
                    ("input".into(), serde_json::json!(self)),
                ]),
            )
            .to_line(),
        )
    }

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn decode(line: &str) -> Option<Self> {
        let env = Envelope::parse_line(line).ok()?;
        let Body::Event(mut body) = env.body else {
            return None;
        };
        if env.from != PluginName::engine()
            || body.len() != 2
            || body.get("kind")?.as_str()? != PEER_INPUT
        {
            return None;
        }
        let input: Self = serde_json::from_value(body.remove("input")?).ok()?;
        (!input.lines.is_empty()).then_some(input)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum LogFrame {
    Historical {
        position: NonZeroUsize,
        // Pre-launch position alone does not imply a seeded row. LogEntry
        // deliberately omits this transient bit from its persisted shape.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        seeded: bool,
        row: LogEntry,
    },
    SnapshotEnd {
        through: usize,
    },
    Live {
        position: NonZeroUsize,
        row: LogEntry,
    },
}

impl LogFrame {
    pub(super) fn encode(&self) -> Result<String, AdmissionError> {
        executor_line(
            Envelope::event(
                PluginName::engine(),
                Timestamp::now(),
                Map::from_iter([
                    ("kind".into(), EXECUTOR_LOG.into()),
                    // LogFrame only contains JSON primitives, structs and strings.
                    ("delivery".into(), serde_json::json!(self)),
                ]),
            )
            .to_line(),
        )
    }

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn decode(line: &str) -> Option<Self> {
        let env = Envelope::parse_line(line).ok()?;
        let Body::Event(mut body) = env.body else {
            return None;
        };
        if env.from != PluginName::engine()
            || body.len() != 2
            || body.get("kind")?.as_str()? != EXECUTOR_LOG
        {
            return None;
        }
        serde_json::from_value(body.remove("delivery")?).ok()
    }
}

/// The executor retains only validation state, never another log. Poison the
/// cursor on a discontinuity so catching a Lua error cannot reopen admission.
#[derive(Default)]
#[cfg(feature = "embedded-lua")]
pub(crate) enum ReplayCursor {
    #[default]
    Start,
    Historical(usize),
    Live(usize),
    Failed,
}

#[cfg(feature = "embedded-lua")]
impl ReplayCursor {
    #[cfg(feature = "embedded-lua")]
    pub(crate) fn observe(&mut self, frame: Option<&LogFrame>) -> bool {
        let next = match (&*self, frame) {
            (Self::Start, Some(LogFrame::SnapshotEnd { through: 0 })) => Self::Live(0),
            (Self::Historical(last), Some(LogFrame::SnapshotEnd { through }))
                if last == through =>
            {
                Self::Live(*through)
            }
            (Self::Start, Some(LogFrame::Historical { position, .. })) if position.get() == 1 => {
                Self::Historical(1)
            }
            (Self::Historical(last), Some(LogFrame::Historical { position, .. }))
                if last.checked_add(1) == Some(position.get()) =>
            {
                Self::Historical(position.get())
            }
            (Self::Live(last), Some(LogFrame::Live { position, .. }))
                if last.checked_add(1) == Some(position.get()) =>
            {
                Self::Live(position.get())
            }
            _ => Self::Failed,
        };
        *self = next;
        !matches!(self, Self::Failed)
    }

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn at_live_tail(&self, through: usize) -> bool {
        matches!(self, Self::Live(last) if *last == through)
    }

    #[cfg(feature = "embedded-lua")]
    pub(crate) fn is_live(&self) -> bool {
        matches!(self, Self::Live(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_log::Origin;

    fn row() -> LogEntry {
        LogEntry {
            ts: Timestamp::now().to_iso8601(),
            origin: Origin::Step,
            historical: false,
            target: None,
            payload: "test".into(),
        }
    }

    #[test]
    fn skipped_history_or_a_false_marker_poison_the_cursor() {
        let history = LogFrame::Historical {
            seeded: false,
            position: NonZeroUsize::MIN,
            row: row(),
        };
        let marker = LogFrame::SnapshotEnd { through: 1 };
        let mut missing = ReplayCursor::default();
        assert!(!missing.observe(Some(&marker)));
        assert!(!missing.observe(Some(&history)));
        assert!(!missing.is_live());

        let mut truncated = ReplayCursor::default();
        assert!(truncated.observe(Some(&history)));
        assert!(!truncated.observe(Some(&LogFrame::SnapshotEnd { through: 2 })));
        assert!(!truncated.observe(Some(&marker)));
    }

    #[test]
    fn live_gap_closes_admission_instead_of_skipping_a_position() {
        let mut cursor = ReplayCursor::default();
        assert!(cursor.observe(Some(&LogFrame::SnapshotEnd { through: 0 })));
        assert!(cursor.is_live());
        assert!(!cursor.observe(Some(&LogFrame::Live {
            position: NonZeroUsize::new(2).unwrap(),
            row: row()
        })));
        assert!(!cursor.is_live());
    }
}
