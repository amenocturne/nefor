//! NCP line framing shared by the engine and the executor: the wire size
//! bound and the admission check applied before a frame is published.

/// Maximum line length in bytes (§2: 16 MiB default).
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
    #[error("action_registration_refused: stale native id or too many outstanding actions")]
    ActionRegistrationRefused,
}

impl AdmissionError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::FrameTooLarge { .. } => "frame_too_large",
            Self::InvalidFraming => "invalid_framing",
            Self::Unavailable(_) => "unavailable",
            Self::WriterClosed(_) => "writer_closed",
            Self::ActionRegistrationRefused => "action_registration_refused",
        }
    }
}

/// Normalize one optional final LF and validate the LF-inclusive wire size.
pub fn admit_frame(mut payload: String) -> Result<String, AdmissionError> {
    if payload.ends_with('\n') {
        payload.pop();
    }
    if payload.contains('\n') {
        return Err(AdmissionError::InvalidFraming);
    }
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
/// connections and the executor's stdio connection.
#[cfg(feature = "io")]
mod io {
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::io::{AsyncRead, AsyncWrite, BufReader};
    use tokio::sync::mpsc;

    /// A boxed `AsyncRead + Send + Unpin` read half of a connection.
    pub type BoxedReader = Pin<Box<dyn AsyncRead + Send + Unpin>>;

    /// A boxed `AsyncWrite + Send + Unpin` write half of a connection.
    pub type BoxedWriter = Pin<Box<dyn AsyncWrite + Send + Unpin>>;

    /// Unique, broker-local identifier for a connection. Monotonic from 1.
    /// `0` is reserved and never issued — distinguishes a default-initialized
    /// handle from a live connection.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct ConnectionId(u64);

    impl ConnectionId {
        /// Construct from the atomic generator below.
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
        /// A raw line read from the plugin, with the trailing newline stripped.
        /// The broker does not parse; it timestamps and hands off to step.
        Line(String),
        /// Reader loop ended — EOF, framing cap exceeded, or a transport IO
        /// error. Broker logs the departure; peers that care about peer
        /// liveness rely on plugin-authored conventions.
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
        /// Line exceeded the 16 MiB bound (§2). Treated as a framing error.
        LineTooLong,
    }

    /// Read LF-delimited UTF-8 frames of at most `limit` bytes, forwarding each
    /// non-empty line and finally the reason the reader stopped.
    pub async fn read_frames<I: Copy>(
        id: I,
        reader: BoxedReader,
        tx: mpsc::Sender<(I, ConnectionInbound)>,
        require_lf: bool,
        limit: usize,
    ) {
        let mut buf = BufReader::with_capacity(64 * 1024, reader);
        let mut line = String::new();
        loop {
            line.clear();
            // Use a manual read-line with a byte cap so a pathological giant
            // line doesn't balloon memory. read_line() has no built-in cap.
            let end = match read_line_capped(&mut buf, &mut line, limit).await {
                Ok(ReadLine::Ok(n)) => {
                    if n == 0 || (require_lf && !line.ends_with('\n')) {
                        ReaderEnd::Eof
                    } else {
                        // Strip trailing newline(s).
                        while line.ends_with('\n') || line.ends_with('\r') {
                            line.pop();
                        }
                        // Empty line after trim — ignore and continue.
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
                Ok(ReadLine::TooLong) => ReaderEnd::LineTooLong,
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

    #[derive(Debug)]
    enum ReadLine {
        Ok(usize),
        TooLong,
    }

    async fn read_line_capped<R: AsyncRead + Unpin>(
        reader: &mut BufReader<R>,
        out: &mut String,
        max: usize,
    ) -> std::io::Result<ReadLine> {
        use tokio::io::AsyncBufReadExt;

        // Inspect the BufReader's bounded chunks before copying them. `read_until`
        // only checks the cap after it has allocated the complete line, which lets
        // an unterminated peer-controlled frame grow without bound.
        let mut bytes = Vec::with_capacity(256);
        loop {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                break;
            }

            let chunk_len = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |index| index + 1);
            if chunk_len > max.saturating_sub(bytes.len()) {
                return Ok(ReadLine::TooLong);
            }

            bytes.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            if bytes.ends_with(b"\n") {
                break;
            }
        }

        if bytes.is_empty() {
            return Ok(ReadLine::Ok(0));
        }
        match String::from_utf8(bytes) {
            Ok(s) => {
                out.push_str(&s);
                Ok(ReadLine::Ok(out.len()))
            }
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid UTF-8 in NCP line",
            )),
        }
    }

    #[derive(Debug, Clone, Copy)]
    pub enum WriterEnd {
        QueueOverflow,
        WriteIo,
        FlushIo,
    }

    impl WriterEnd {
        pub fn phase(self) -> &'static str {
            match self {
                Self::QueueOverflow | Self::WriteIo => "write",
                Self::FlushIo => "flush",
            }
        }
        pub fn kind(self) -> &'static str {
            match self {
                Self::QueueOverflow => "queue_overflow",
                Self::WriteIo => "write_io",
                Self::FlushIo => "flush_io",
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tokio::io::{duplex, AsyncWriteExt};

        #[tokio::test]
        async fn capped_reader_decodes_split_cyrillic_and_distinguishes_invalid_bytes() {
            let mut reader = BufReader::with_capacity(1, "Ж Cyrillic\n".as_bytes());
            let mut line = String::new();
            assert!(matches!(
                read_line_capped(&mut reader, &mut line, 32).await.unwrap(),
                ReadLine::Ok(_)
            ));
            assert_eq!(line, "Ж Cyrillic\n");
            let mut reader = BufReader::with_capacity(1, &b"\xff\n"[..]);
            let error = read_line_capped(&mut reader, &mut String::new(), 32)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        }

        #[tokio::test]
        async fn capped_reader_rejects_oversized_unterminated_input_at_the_boundary() {
            let max = 32;
            let (mut client, server) = duplex(128);
            client.write_all(&vec![b'x'; max + 1]).await.unwrap();

            let mut reader = BufReader::with_capacity(8, server);
            let mut line = String::new();
            let result = read_line_capped(&mut reader, &mut line, max).await.unwrap();

            assert!(matches!(result, ReadLine::TooLong));
            assert!(line.is_empty(), "oversized input must not enter the String");
            assert!(
                reader.buffer().len() <= 8,
                "only the bounded BufReader chunk may remain allocated"
            );
        }

        #[tokio::test]
        async fn capped_reader_accepts_a_line_exactly_at_the_limit() {
            let max = 32;
            let (mut client, server) = duplex(128);
            let payload = vec![b'x'; max - 1];
            client.write_all(&payload).await.unwrap();
            client.write_all(b"\n").await.unwrap();

            let mut reader = BufReader::with_capacity(8, server);
            let mut line = String::new();
            let result = read_line_capped(&mut reader, &mut line, max).await.unwrap();

            assert!(matches!(result, ReadLine::Ok(n) if n == max));
            assert_eq!(line.as_bytes(), [payload.as_slice(), b"\n"].concat());
        }
    }
}
