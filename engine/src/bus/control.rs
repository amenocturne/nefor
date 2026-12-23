//! Bus commands and results, each encoded as one top-level JSON line.

use std::num::{NonZeroU64, NonZeroUsize};

use serde::{Deserialize, Serialize};

/// A nonempty process identifier chosen by the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ProcessName(String);

impl ProcessName {
    /// Construct a name without reserving any application identifiers.
    pub fn new(name: impl Into<String>) -> Result<Self, EmptyProcessName> {
        Self::try_from(name.into())
    }
    /// The name supplied by the client.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The client supplied an empty process name.
#[derive(Debug, thiserror::Error)]
#[error("empty process name")]
pub struct EmptyProcessName;

impl TryFrom<String> for ProcessName {
    type Error = EmptyProcessName;
    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.is_empty() {
            Err(EmptyProcessName)
        } else {
            Ok(Self(name))
        }
    }
}

impl std::fmt::Display for ProcessName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Commands sent to the broker over a command-framed connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusCommand {
    /// Exit the engine with this status, without a receipt.
    Exit {
        /// Engine process exit code.
        code: i32,
    },
    /// Start a command and observe its stdout, wait and transport faults.
    Spawn {
        /// Correlation ID for this operation.
        request_id: NonZeroU64,
        /// Name of the process.
        peer: ProcessName,
        /// Executable followed by its arguments.
        command: Vec<String>,
        /// Whether to assign terminal foreground authority.
        foreground: bool,
    },
    /// Queue opaque lines on a peer's stdin.
    Deliver {
        /// Correlation ID for this operation.
        request_id: NonZeroU64,
        /// Name of the process.
        peer: ProcessName,
        /// Lines, without newline delimiters.
        lines: Vec<String>,
    },
    /// Queue EOF after already-queued lines.
    CloseInput {
        /// Correlation ID for this operation.
        request_id: NonZeroU64,
        /// Name of the process.
        peer: ProcessName,
    },
    /// Kill the child's process group, even after closing stdin.
    Kill {
        request_id: NonZeroU64,
        peer: ProcessName,
    },
    /// List current process names.
    Peers {
        /// Correlation ID echoed by the broker.
        request_id: NonZeroU64,
    },
    /// Append the entire batch at consecutive positions.
    Publish {
        /// Correlation ID echoed by the broker.
        request_id: NonZeroU64,
        /// Rows in append order; an empty batch leaves the log unchanged.
        batch: Vec<String>,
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

/// Results, positioned rows, and live observations written by the broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusFrame {
    /// Result of a process operation, not a delivery or persistence guarantee.
    ProcessResult {
        /// Correlation ID for this operation.
        request_id: NonZeroU64,
        /// Error when the operation could not be completed.
        error: Option<ProcessError>,
    },
    /// Names of currently connected processes.
    Peers {
        /// Correlation ID for this operation.
        request_id: NonZeroU64,
        /// Names of processes with open input.
        peers: Vec<ProcessName>,
    },
    /// An owner-only notification interleaved with entries of the same read.
    Observation {
        /// Log tail at observation admission, not a row position.
        through: usize,
        /// The observed output or terminal event.
        observation: ProcessObservation,
    },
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
        /// Opaque message as published.
        row: String,
    },
}

/// Why a process operation could not be completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessError {
    /// No running process has this name, or its input is already closed.
    #[error("unavailable: process '{peer}' is not running or its input is closed")]
    Unavailable {
        /// Name of the process.
        peer: ProcessName,
    },
    /// The process stopped reading its input.
    #[error("writer_closed: process '{peer}' stopped reading its input")]
    WriterClosed {
        /// Name of the process.
        peer: ProcessName,
    },
    /// Anything else, such as a command that could not be started.
    #[error("{message}")]
    Failed {
        /// What went wrong.
        message: String,
    },
}

/// Observations are delivered live on the owner's stdio connection, never replayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessObservation {
    /// Complete stdout lines in pipe order.
    Stdout {
        /// Client-supplied peer name.
        peer: ProcessName,
        /// One or more lines, without their newline delimiters.
        lines: Vec<String>,
    },
    /// One stderr line, including the LF if present.
    Stderr { peer: ProcessName, line: String },
    /// A wait outcome from the process watcher, not a pipe failure.
    Exit {
        /// Client-supplied peer name.
        peer: ProcessName,
        /// Tagged outcome, with code, signal, or reason when applicable.
        outcome: serde_json::Value,
    },
    /// A failed pipe operation, independent of OS exit.
    TransportError {
        /// Client-supplied peer name.
        peer: ProcessName,
        /// Operation that encountered the fault.
        phase: String,
        /// Tagged transport failure, with detail when applicable.
        reason: serde_json::Value,
    },
}
