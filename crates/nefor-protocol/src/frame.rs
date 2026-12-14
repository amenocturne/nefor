//! NCP line framing: admission before a frame can be published.

/// Maximum line length in bytes.
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Admission is checked before publication or channel enqueue.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmissionError {
    #[error("frame_too_large: {bytes} wire bytes exceeds {limit_bytes}")]
    FrameTooLarge { bytes: usize, limit_bytes: usize },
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
            Self::FrameTooLarge { .. } => "frame_too_large",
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

/// Normalize one optional final LF and validate the LF-inclusive wire size.
pub fn admit_frame(payload: String) -> Result<String, AdmissionError> {
    let payload = normalize_line(payload)?;
    let bytes = payload.len().saturating_add(1);
    if bytes > MAX_LINE_BYTES {
        return Err(AdmissionError::FrameTooLarge {
            bytes,
            limit_bytes: MAX_LINE_BYTES,
        });
    }
    Ok(payload)
}

#[cfg(feature = "io")]
pub use io::*;

/// Framed line reading over async byte streams, shared by the engine's peer
/// connections and a bus client's connection.
#[cfg(feature = "io")]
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

    /// Read LF-delimited UTF-8 frames, forwarding each
    /// non-empty line and finally the reason the reader stopped.
    pub async fn read_frames<I: Copy>(
        id: I,
        reader: BoxedReader,
        tx: mpsc::Sender<(I, ConnectionInbound)>,
        require_lf: bool,
    ) {
        let mut buf = BufReader::with_capacity(64 * 1024, reader);
        let mut line = String::new();
        loop {
            line.clear();
            let end = match buf.read_line(&mut line).await {
                Ok(n) => {
                    if n == 0 || (require_lf && !line.ends_with('\n')) {
                        ReaderEnd::Eof
                    } else {
                        while line.ends_with('\n') || line.ends_with('\r') {
                            line.pop();
                        }
                        if line.is_empty() {
                            continue;
                        }
                        if tx
                            .send((id, ConnectionInbound::Line(std::mem::take(&mut line))))
                            .await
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
            let _ = tx
                .send((id, ConnectionInbound::Closed { reason: end }))
                .await;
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn reader_decodes_split_utf8_and_reports_invalid_bytes() {
            let line = format!("{}Ж", "x".repeat(64 * 1024 - 1));
            let mut input = line.as_bytes().to_vec();
            input.extend_from_slice(b"\n\xff\n");
            let (tx, mut rx) = mpsc::channel(2);
            read_frames((), Box::pin(std::io::Cursor::new(input)), tx, false).await;
            assert!(
                matches!(rx.recv().await, Some(((), ConnectionInbound::Line(text))) if text == line)
            );
            assert!(matches!(
                rx.recv().await,
                Some((
                    (),
                    ConnectionInbound::Closed {
                        reason: ReaderEnd::InvalidUtf8
                    }
                ))
            ));
        }
    }
}
