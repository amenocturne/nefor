//! Process transport — the bytes-level interface between the broker and a
//! connection.
//!
//! The broker uses trait objects so tests can substitute in-memory
//! channels for a subprocess’s stdio.

use std::pin::Pin;

pub use crate::bus::frame::{BoxedReader, BoxedWriter};

pub struct Transport {
    /// Read half: opaque lines for child processes, or `BusCommand` JSON lines for command connections.
    pub reader: BoxedReader,
    /// Write half: opaque lines for child processes, or `BusFrame` JSON lines for command connections.
    pub writer: BoxedWriter,
    pub stderr: Option<BoxedReader>,
    pub group: Option<ProcessGroup>,
    pub exit: ExitWatcher,
}

pub struct ProcessGroup(pub(super) libc::pid_t);

impl ProcessGroup {
    pub(super) fn kill(&self) -> std::io::Result<()> {
        if unsafe { libc::killpg(self.0, libc::SIGKILL) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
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
    /// The engine could not observe the process outcome.
    Unknown { reason: String },
}
