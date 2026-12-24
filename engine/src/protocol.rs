//! What the client asks the engine for, and what the engine tells it. Each
//! command and each frame is one line of JSON.

use std::num::NonZeroUsize;

use serde::{Deserialize, Serialize};

/// The name the client gave a program, for its lines and later commands.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessName(pub String);

impl std::fmt::Display for ProcessName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What the client sends. Each command is done and answered before the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusCommand {
    /// Exit the engine with this status. There is no answer.
    Exit { code: i32 },
    /// Start a program: its file and its arguments, without a shell. No other
    /// running program may have the same name.
    Spawn {
        peer: ProcessName,
        command: Vec<String>,
    },
    /// Queue one line on a program's stdin. A newline at its end is ignored.
    Deliver { peer: ProcessName, line: String },
    /// Close a program's stdin after the lines already queued.
    CloseInput { peer: ProcessName },
    /// Kill a program and what it started, that is, its process group.
    Kill { peer: ProcessName },
    /// Append rows to the log, all of them next to each other.
    Publish { batch: Vec<String> },
    /// Read the log from this position on, now and as it grows. Positions start
    /// at 1. Another read replaces this one.
    ReadFrom { position: NonZeroUsize },
}

/// What the engine sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BusFrame {
    /// The answer to a command about a program. No error means the engine took
    /// the command, not that the program has read or done anything.
    ProcessResult { error: Option<ProcessError> },
    /// The answer to `Publish`: the rows are in the log, which now ends at
    /// `through`. Zero means that it is empty.
    Published { through: usize },
    /// The answer to `ReadFrom`. The log ends at `through` now.
    Reading { through: usize },
    /// One row of the log that the client reads.
    Entry { position: NonZeroUsize, row: String },
    /// Something a program did, when the log ended at `through`. The rows up to
    /// there come first. Observations wait until the client reads the log, and
    /// are told once.
    Observation {
        through: usize,
        observation: ProcessObservation,
    },
}

/// What a program did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessObservation {
    /// It wrote these lines to stdout. They have no newline at the end.
    Stdout {
        peer: ProcessName,
        lines: Vec<String>,
    },
    /// It wrote this line to stderr.
    Stderr { peer: ProcessName, line: String },
    /// It ended, and all it wrote has been told. `code` is its exit status, or
    /// 128 and the number of the signal that killed it, as in a shell.
    Exit { peer: ProcessName, code: i32 },
}

/// Why the engine did not take a command about a program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessError {
    #[error("{NotOneLine}")]
    InvalidFraming,
    #[error("unavailable: process '{peer}' is not running or its input is closed")]
    Unavailable { peer: ProcessName },
    /// Anything else, such as a program that can't be started.
    #[error("{message}")]
    Failed { message: String },
}

impl ProcessError {
    /// The error's name in Lua.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidFraming => NotOneLine::CODE,
            Self::Unavailable { .. } => "unavailable",
            Self::Failed { .. } => "failed",
        }
    }
}

impl From<NotOneLine> for ProcessError {
    fn from(_: NotOneLine) -> Self {
        Self::InvalidFraming
    }
}

/// A text that must be one line has a newline inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid_framing: embedded LF")]
pub struct NotOneLine;

impl NotOneLine {
    /// The error's name in Lua.
    pub const CODE: &str = "invalid_framing";
}

/// The text without the newline that may end it.
pub fn one_line(mut text: String) -> Result<String, NotOneLine> {
    if text.ends_with('\n') {
        text.pop();
    }
    if text.contains('\n') {
        return Err(NotOneLine);
    }
    Ok(text)
}
