//! Bus commands and results, each encoded as one top-level JSON line.

use std::num::{NonZeroU64, NonZeroUsize};

use serde::{Deserialize, Serialize};

use crate::event_log::LogEntry;

/// Commands sent to the broker over a command-framed connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusCommand {
    /// Append the entire batch at consecutive positions.
    Publish {
        /// Correlation ID echoed by the broker.
        request_id: NonZeroU64,
        /// Rows in append order; an empty batch leaves the log unchanged.
        batch: Vec<LogEntry>,
    },
    /// Replace the read on this connection. The `Reading` result separates
    /// previously queued entries from entries for the new read.
    ReadFrom {
        /// Correlation ID echoed by the broker.
        request_id: NonZeroU64,
        /// One-based, inclusive start. A position beyond the tail waits for appends.
        position: NonZeroUsize,
    },
}

/// Results and positioned rows written by the broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusFrame {
    /// The batch was appended to the in-memory log, not necessarily persisted.
    Published {
        /// ID of the publish command.
        request_id: NonZeroU64,
        /// Tail after the operation, zero for an empty log.
        through: usize,
    },
    /// The read was opened. Catch-up and later appends use the same entry frame.
    Reading {
        /// ID of the read command.
        request_id: NonZeroU64,
        /// Tail when opening the read, zero for an empty log.
        through: usize,
    },
    /// A row of the connection's current read.
    Entry {
        /// One-based log position.
        position: NonZeroUsize,
        /// Recorded row, without delivery metadata.
        row: LogEntry,
    },
}
