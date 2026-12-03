//! A single plugin connection: read loop, write queue.
//!
//! Post-Slice-2-I3 the broker is protocol-agnostic: it shuttles raw lines
//! in both directions without parsing the NCP envelope. The reader task
//! reads one newline-delimited UTF-8 string at a time (capped at
//! [`MAX_LINE_BYTES`]) and hands the raw line to the broker. The writer
//! task writes whatever bytes the broker queues onto the wire.
//!
//! Framing-level errors (line exceeds the 16 MiB bound, non-UTF-8 bytes,
//! or transport IO error) end the reader; the broker decides whether to
//! tear the connection down via the exit watcher or reader-closed signal.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::ncp::transport::{ExitOutcome, ExitWatcher};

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

/// Outbound payload destined for one connection's write queue.
///
/// `Close` is special: the writer task drains any preceding `Send`s,
/// flushes the writer, then exits. It's how the broker sequences
/// "send, then close" atomically.
#[derive(Debug)]
pub enum ConnectionOutbound {
    /// Send these bytes verbatim. Caller is responsible for including a
    /// trailing `\n` (or whatever framing the wire expects) — the writer
    /// does not add one.
    Send(String),
    /// A private delivery that grants the producer credit only after flush.
    SendTracked(String, tokio::sync::oneshot::Sender<()>),
    /// Send a pre-ordered batch without applying the live-traffic overflow
    /// policy to any of its lines. The writer still drains earlier sends
    /// first and later sends (including `Close`) only after the full batch.
    SendLosslessBatch(Vec<String>),
    /// Close the connection after draining the preceding sends.
    Close,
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

/// Default per-connection receive queue capacity (§6).
pub const DEFAULT_QUEUE_CAPACITY: usize = 1024;

/// Spawn the reader task. Reads one line at a time, strips the trailing
/// newline, and forwards [`ConnectionInbound::Line`] to `tx`. Returns when
/// EOF, the broker closes `tx`, or a framing/IO error occurs.
pub async fn run_reader(
    id: ConnectionId,
    reader: Pin<Box<dyn AsyncRead + Send + Unpin>>,
    tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
) {
    run_reader_with_framing(id, reader, tx, false, MAX_LINE_BYTES).await;
}

pub(super) async fn run_framed_reader(
    id: ConnectionId,
    reader: super::transport::BoxedReader,
    tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
) {
    run_reader_with_framing(
        id,
        reader,
        tx,
        true,
        super::executor_append::MAX_EXECUTOR_LINE_BYTES,
    )
    .await;
}

async fn run_reader_with_framing(
    id: ConnectionId,
    reader: super::transport::BoxedReader,
    tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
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
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => ReaderEnd::InvalidUtf8,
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

/// Write queued lines; exceeding the live queue cap ends the transport.
/// Finite batches do not count toward that cap. Without a transport failure,
/// earlier sends, batches, later sends, and close drain in FIFO order.
/// The upstream channel is unbounded so the broker never waits for a writer.
pub async fn run_writer_observed(
    id: ConnectionId,
    writer: Pin<Box<dyn AsyncWrite + Send + Unpin>>,
    rx: mpsc::UnboundedReceiver<ConnectionOutbound>,
    cap: usize,
    failure: oneshot::Sender<WriterEnd>,
    notices: mpsc::Sender<ConnectionId>,
) {
    if let Err(reason) = run_writer(writer, rx, cap).await {
        // Commit the outcome before awaiting space in the broker's wakeup channel.
        if failure.send(reason).is_ok() {
            let _ = notices.send(id).await;
        }
    }
}

async fn run_writer(
    mut writer: Pin<Box<dyn AsyncWrite + Send + Unpin>>,
    mut rx: mpsc::UnboundedReceiver<ConnectionOutbound>,
    cap: usize,
) -> Result<(), WriterEnd> {
    let mut q: VecDeque<QueuedOutbound> = VecDeque::with_capacity(cap.min(1024));
    let mut queued_live = 0usize;
    let mut close_after_drain = false;

    loop {
        for _ in 0..4096 {
            match rx.try_recv() {
                Ok(message) => {
                    if enqueue(&mut q, &mut queued_live, cap, message)? {
                        close_after_drain = true;
                        break;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    close_after_drain = true;
                    break;
                }
            }
        }

        if let Some((line, flushed)) = pop_next_line(&mut q, &mut queued_live) {
            writer
                .write_all(line.as_bytes())
                .await
                .map_err(|_| WriterEnd::WriteIo)?;
            writer.flush().await.map_err(|_| WriterEnd::FlushIo)?;
            if let Some(flushed) = flushed {
                let _ = flushed.send(());
            }
            continue;
        }

        if close_after_drain {
            writer.flush().await.map_err(|_| WriterEnd::FlushIo)?;
            let _ = writer.shutdown().await;
            return Ok(());
        }

        close_after_drain = match rx.recv().await {
            Some(message) => enqueue(&mut q, &mut queued_live, cap, message)?,
            None => true,
        };
    }
}

fn enqueue(
    q: &mut VecDeque<QueuedOutbound>,
    queued_live: &mut usize,
    cap: usize,
    message: ConnectionOutbound,
) -> Result<bool, WriterEnd> {
    match message {
        message @ (ConnectionOutbound::Send(_) | ConnectionOutbound::SendTracked(..)) => {
            let (payload, flushed) = match message {
                ConnectionOutbound::Send(payload) => (payload, None),
                ConnectionOutbound::SendTracked(payload, flushed) => (payload, Some(flushed)),
                _ => unreachable!(),
            };
            if *queued_live >= cap {
                return Err(WriterEnd::QueueOverflow);
            }
            q.push_back(QueuedOutbound::Live(payload, flushed));
            *queued_live += 1;
        }
        ConnectionOutbound::SendLosslessBatch(payloads) => {
            if !payloads.is_empty() {
                q.push_back(QueuedOutbound::Batch(payloads.into()));
            }
        }
        ConnectionOutbound::Close => return Ok(true),
    }
    Ok(false)
}

enum QueuedOutbound {
    Live(String, Option<tokio::sync::oneshot::Sender<()>>),
    Batch(VecDeque<String>),
}

fn pop_next_line(
    queue: &mut VecDeque<QueuedOutbound>,
    queued_live: &mut usize,
) -> Option<(String, Option<tokio::sync::oneshot::Sender<()>>)> {
    match queue.front_mut()? {
        QueuedOutbound::Live(..) => {
            let QueuedOutbound::Live(line, flushed) = queue.pop_front()? else {
                unreachable!();
            };
            *queued_live = queued_live.saturating_sub(1);
            Some((line, flushed))
        }
        QueuedOutbound::Batch(lines) => {
            let line = lines.pop_front();
            if lines.is_empty() {
                queue.pop_front();
            }
            line.map(|line| (line, None))
        }
    }
}

/// Pipe a stderr byte stream to tracing, one line per log record, prefixed
/// with the plugin name. Exits on EOF or IO error.
pub async fn run_stderr_pump(plugin_name: String, reader: Pin<Box<dyn AsyncRead + Send + Unpin>>) {
    let mut buf = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match buf.read_line(&mut line).await {
            Ok(0) => return,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\n', '\r']);
                if !trimmed.is_empty() {
                    tracing::info!(plugin = %plugin_name, "{}", trimmed);
                }
            }
            Err(_) => return,
        }
    }
}

/// Wait on the process exit watcher and report the outcome on `tx`. No-op
/// if no watcher was supplied.
pub async fn run_exit_watcher(
    id: ConnectionId,
    watcher: Option<ExitWatcher>,
    tx: mpsc::Sender<(ConnectionId, ExitOutcome)>,
) {
    let watcher = match watcher {
        Some(w) => w,
        None => return,
    };
    let outcome = watcher.await;
    let _ = tx.send((id, outcome)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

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
    async fn writer_reports_write_and_flush_failures_once() {
        struct FaultWriter(bool);
        impl AsyncWrite for FaultWriter {
            fn poll_write(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                bytes: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Ready(if self.0 {
                    Ok(bytes.len())
                } else {
                    Err(std::io::Error::other("write failed"))
                })
            }
            fn poll_flush(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("flush failed")))
            }
            fn poll_shutdown(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        for flush in [false, true] {
            let (tx, rx) = mpsc::unbounded_channel();
            let (notices, mut got) = mpsc::channel(4);
            let (failure, outcome) = oneshot::channel();
            tx.send(ConnectionOutbound::Send("message\n".into()))
                .unwrap();
            run_writer_observed(
                ConnectionId::next(),
                Box::pin(FaultWriter(flush)),
                rx,
                4,
                failure,
                notices,
            )
            .await;
            got.recv().await.unwrap();
            let fault = outcome.await.unwrap();
            assert_eq!(fault.phase(), if flush { "flush" } else { "write" });
            assert!(got.recv().await.is_none());
            assert!(tx.send(ConnectionOutbound::Send("late\n".into())).is_err());
        }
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

    #[tokio::test]
    async fn reader_emits_lines_verbatim() {
        let (mut client, server) = duplex(1024);
        let (tx, mut rx) = mpsc::channel(8);
        let id = ConnectionId::next();
        let handle = tokio::spawn(run_reader(id, Box::pin(server), tx));

        client.write_all(b"hello world\n").await.unwrap();
        drop(client);

        let (got_id, msg) = rx.recv().await.expect("message");
        assert_eq!(got_id, id);
        match msg {
            ConnectionInbound::Line(s) => assert_eq!(s, "hello world"),
            other => panic!("expected line, got {other:?}"),
        }

        let (_, closed) = rx.recv().await.expect("close");
        assert!(
            matches!(
                closed,
                ConnectionInbound::Closed {
                    reason: ReaderEnd::Eof
                }
            ),
            "got {closed:?}"
        );
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn reader_skips_empty_lines() {
        let (mut client, server) = duplex(1024);
        let (tx, mut rx) = mpsc::channel(8);
        let id = ConnectionId::next();
        let handle = tokio::spawn(run_reader(id, Box::pin(server), tx));

        client.write_all(b"\n\nonly\n\n").await.unwrap();
        drop(client);

        let (_, msg) = rx.recv().await.expect("message");
        match msg {
            ConnectionInbound::Line(s) => assert_eq!(s, "only"),
            other => panic!("expected line, got {other:?}"),
        }

        let (_, closed) = rx.recv().await.expect("close");
        assert!(matches!(
            closed,
            ConnectionInbound::Closed {
                reason: ReaderEnd::Eof
            }
        ));
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn writer_drains_lines_verbatim() {
        let (client, server) = duplex(1024);
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(run_writer(Box::pin(server), rx, DEFAULT_QUEUE_CAPACITY));

        tx.send(ConnectionOutbound::Send("first\n".into())).unwrap();
        tx.send(ConnectionOutbound::Send("second\n".into()))
            .unwrap();
        tx.send(ConnectionOutbound::Close).unwrap();

        let mut reader = BufReader::new(client);
        let mut line1 = String::new();
        reader.read_line(&mut line1).await.unwrap();
        assert_eq!(line1, "first\n");
        let mut line2 = String::new();
        reader.read_line(&mut line2).await.unwrap();
        assert_eq!(line2, "second\n");
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn writer_delivers_large_replay_batch_losslessly_to_slow_consumer_then_closes() {
        const DISPLAY_EVENTS: usize = 1_536;

        // The tiny duplex capacity stalls the writer until the simulated TUI
        // starts reading. The replay is deliberately larger than the normal
        // 1,024-line queue cap that caused resumed transcripts to truncate.
        let (client, server) = duplex(64);
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(run_writer(Box::pin(server), rx, 2));

        tx.send(ConnectionOutbound::Send("ready_ok\n".into()))
            .unwrap();
        let mut replay = Vec::with_capacity(DISPLAY_EVENTS + 3);
        replay.push("sessions.replay.start\n".to_owned());
        for index in 0..DISPLAY_EVENTS {
            replay.push(format!("chat.message.append:{index}\n"));
        }
        replay.push("sessions.replay.end\n".to_owned());
        replay.push("sessions.resume_done\n".to_owned());
        tx.send(ConnectionOutbound::SendLosslessBatch(replay))
            .unwrap();
        tx.send(ConnectionOutbound::Send("live.after_resume\n".into()))
            .unwrap();
        tx.send(ConnectionOutbound::Close).unwrap();

        tokio::task::yield_now().await;
        let mut reader = BufReader::new(client);
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).await.unwrap();
            if read == 0 {
                break;
            }
            seen.push(line.trim_end_matches('\n').to_owned());
        }

        assert_eq!(seen.len(), DISPLAY_EVENTS + 5, "replay line was lost");
        assert_eq!(seen[0], "ready_ok");
        assert_eq!(seen[1], "sessions.replay.start");
        assert_eq!(seen[2], "chat.message.append:0");
        assert_eq!(
            seen[2 + DISPLAY_EVENTS / 2],
            format!("chat.message.append:{}", DISPLAY_EVENTS / 2)
        );
        assert_eq!(
            seen[1 + DISPLAY_EVENTS],
            format!("chat.message.append:{}", DISPLAY_EVENTS - 1)
        );
        assert_eq!(seen[2 + DISPLAY_EVENTS], "sessions.replay.end");
        assert_eq!(seen[3 + DISPLAY_EVENTS], "sessions.resume_done");
        assert_eq!(seen[4 + DISPLAY_EVENTS], "live.after_resume");
        handle.await.unwrap().unwrap();
    }
}
