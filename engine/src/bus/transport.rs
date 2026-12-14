//! Process transport — the bytes-level interface between the broker and a
//! connection.
//!
//! The broker uses trait objects so tests can substitute in-memory
//! channels for a subprocess’s stdio.

use std::pin::Pin;

use tokio::io::AsyncRead;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

// The broker's read half of a process connection is stdout for stdio
// transports, or a `tokio::io::DuplexStream` half in unit tests.
pub use nefor_protocol::frame::{BoxedReader, BoxedWriter};

/// A transport's stderr channel. `None` for transports that don't carry one
/// (e.g. in-memory test transports). Stderr is piped to `tracing` at INFO
/// level with a process-name prefix; it's not part of the bus.
pub type BoxedStderr = Option<Pin<Box<dyn AsyncRead + Send + Unpin>>>;

/// A connection transport handed to the broker, with optional stderr and process wait.
pub struct Transport {
    /// Read half: opaque lines for child processes, or `BusCommand` JSON lines for command connections.
    pub reader: BoxedReader,
    /// Write half: opaque lines for child processes, or `BusFrame` JSON lines for command connections.
    pub writer: BoxedWriter,
    /// Stderr channel (optional). For stdio transports this is the child's
    /// stderr; broker pipes it to `tracing` and never forwards to processes.
    pub stderr: BoxedStderr,
    /// On stdio transports this drives the subprocess to completion and
    /// reports its exit status. `None` for in-memory transports that have
    /// no process to wait on.
    pub exit: Option<ExitWatcher>,
}

/// Resolves to the process's exit outcome. For stdio transports this wraps
/// `tokio::process::Child::wait`.
pub type ExitWatcher = Pin<Box<dyn std::future::Future<Output = ExitOutcome> + Send>>;

/// Closed account of how a process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitOutcome {
    /// Process exited successfully.
    CleanExit,
    /// Process returned a non-zero exit code.
    ExitCode(i32),
    /// Process was terminated by an operating-system signal.
    Signal(i32),
    /// Process ended unsuccessfully but the platform exposed neither code nor signal.
    Crash,
    /// The process could not be spawned.
    SpawnFailure { reason: String },
    /// The engine could not observe the process outcome.
    Unknown { reason: String },
}

pub fn stdio_transport(
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    exit: ExitWatcher,
) -> Transport {
    Transport {
        reader: Box::pin(stdout),
        writer: Box::pin(stdin),
        stderr: Some(Box::pin(stderr)),
        exit: Some(exit),
    }
}
