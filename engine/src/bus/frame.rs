//! Line framing: admission before a line can be published, and the framed
//! line reader shared by the engine's peer connections and a bus client.

/// Admission is checked before publication or channel enqueue.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmissionError {
    #[error("invalid_framing: embedded LF")]
    InvalidFraming,
    #[error("unavailable: target plugin '{0}' is not connected")]
    Unavailable(String),
    #[error("writer_closed: target plugin '{0}' disconnected during delivery")]
    WriterClosed(String),
}

impl AdmissionError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::InvalidFraming => "invalid_framing",
            Self::Unavailable(_) => "unavailable",
            Self::WriterClosed(_) => "writer_closed",
        }
    }
}

/// Strip one optional final LF and reject embedded line breaks.
pub fn normalize_line(mut payload: String) -> Result<String, AdmissionError> {
    if payload.ends_with('\n') {
        payload.pop();
    }
    if payload.contains('\n') {
        return Err(AdmissionError::InvalidFraming);
    }
    Ok(payload)
}

pub use io::*;

mod io {
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
    use tokio::sync::mpsc;

    /// A boxed `AsyncRead + Send + Unpin` read half of a connection.
    pub type BoxedReader = Pin<Box<dyn AsyncRead + Send + Unpin>>;

    /// A boxed `AsyncWrite + Send + Unpin` write half of a connection.
    pub type BoxedWriter = Pin<Box<dyn AsyncWrite + Send + Unpin>>;

    /// Broker-local connection identifier. Zero is reserved for an unassigned ID.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct ConnectionId(u64);

    impl ConnectionId {
        /// Allocate the next unique connection ID.
        pub fn next() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            Self(NEXT.fetch_add(1, Ordering::Relaxed))
        }
    }

    impl std::fmt::Display for ConnectionId {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "conn#{}", self.0)
        }
    }

    /// Inbound signal a connection's reader sends to the broker.
    #[derive(Debug)]
    pub enum ConnectionInbound {
        /// A raw line read from the connection, with trailing line endings stripped.
        Line(String),
        /// Reader loop stopped due to EOF, framing error, invalid UTF-8, or read I/O error.
        Closed {
            /// Why the reader stopped.
            reason: ReaderEnd,
        },
    }

    /// Why a reader loop stopped.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ReaderEnd {
        /// Clean EOF.
        Eof,
        /// Transport-level read IO error.
        IoError,
        /// A complete frame contains invalid UTF-8.
        InvalidUtf8,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Framing {
        Command,
        Stdout,
        Stderr,
    }

    /// Read LF-delimited UTF-8 frames, forwarding each
    /// line (including empty process output) and finally the reason the reader stopped.
    pub async fn read_frames<I: Copy>(
        id: I,
        reader: BoxedReader,
        tx: mpsc::UnboundedSender<(I, ConnectionInbound)>,
        framing: Framing,
    ) {
        let require_lf = framing == Framing::Command;
        let mut buf = BufReader::with_capacity(64 * 1024, reader);
        let mut line = String::new();
        loop {
            line.clear();
            let end = match buf.read_line(&mut line).await {
                Ok(n) => {
                    if n == 0 || (require_lf && !line.ends_with('\n')) {
                        ReaderEnd::Eof
                    } else {
                        if framing != Framing::Stderr && line.ends_with('\n') {
                            line.pop();
                        }
                        if require_lf && line.trim_end_matches('\r').is_empty() {
                            continue;
                        }
                        if tx
                            .send((id, ConnectionInbound::Line(std::mem::take(&mut line))))
                            .is_err()
                        {
                            return;
                        }
                        continue;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    ReaderEnd::InvalidUtf8
                }
                Err(_) => ReaderEnd::IoError,
            };
            let _ = tx.send((id, ConnectionInbound::Closed { reason: end }));
            return;
        }
    }

    #[derive(Debug, Clone, Copy)]
    pub enum WriterEnd {
        WriteIo,
        FlushIo,
    }

    impl WriterEnd {
        pub fn phase(self) -> &'static str {
            match self {
                Self::WriteIo => "write",
                Self::FlushIo => "flush",
            }
        }
        pub fn kind(self) -> &'static str {
            match self {
                Self::WriteIo => "write_io",
                Self::FlushIo => "flush_io",
            }
        }
    }
}

#[cfg(test)]
mod tests;
