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
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use nefor_protocol::executor_append::MAX_EXECUTOR_LINE_BYTES;
use nefor_protocol::executor_lag::{LagStep, LagWatch, REPORT_AFTER};
use nefor_protocol::frame::{
    read_frames, BoxedReader, ConnectionId, ConnectionInbound, WriterEnd, MAX_LINE_BYTES,
};

use crate::ncp::transport::{ExitOutcome, ExitWatcher};

/// How often a writer checks whether its peer has fallen behind.
const LAG_CHECK: Duration = Duration::from_millis(500);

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
    /// Close the connection after draining the preceding sends.
    Close,
}

/// Spawn the reader task. Reads one line at a time, strips the trailing
/// newline, and forwards [`ConnectionInbound::Line`] to `tx`. Returns when
/// EOF, the broker closes `tx`, or a framing/IO error occurs.
pub async fn run_reader(
    id: ConnectionId,
    reader: Pin<Box<dyn AsyncRead + Send + Unpin>>,
    tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
) {
    read_frames(id, reader, tx, false, MAX_LINE_BYTES).await;
}

pub(super) async fn run_framed_reader(
    id: ConnectionId,
    reader: BoxedReader,
    tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
) {
    read_frames(id, reader, tx, true, MAX_EXECUTOR_LINE_BYTES).await;
}

/// Write queued lines in FIFO order, then close after a `Close` or when the
/// broker drops its sender. The queue has no cap: a peer that reads slowly
/// is reported, never dropped or cut off (principle 52). Only a write or
/// flush error ends the transport.
pub async fn run_writer_observed(
    id: ConnectionId,
    label: String,
    writer: Pin<Box<dyn AsyncWrite + Send + Unpin>>,
    rx: mpsc::UnboundedReceiver<ConnectionOutbound>,
    failure: oneshot::Sender<WriterEnd>,
    notices: mpsc::Sender<ConnectionId>,
) {
    if let Err(reason) = run_writer(&label, writer, rx).await {
        // Commit the outcome before awaiting space in the broker's wakeup channel.
        if failure.send(reason).is_ok() {
            let _ = notices.send(id).await;
        }
    }
}

struct Queued {
    at: Instant,
    line: String,
    flushed: Option<oneshot::Sender<()>>,
}

/// What the writer holds for its peer, for lag reports.
#[derive(Default)]
struct WriterBacklog {
    queue: VecDeque<Queued>,
    bytes: usize,
    /// When the line being written now was queued, and its size.
    writing: Option<(Instant, usize)>,
    written: u64,
    last_written: Option<Instant>,
    lag: LagWatch,
    written_at_report: u64,
}

impl WriterBacklog {
    fn push(&mut self, line: String, flushed: Option<oneshot::Sender<()>>) {
        self.bytes += line.len();
        self.queue.push_back(Queued {
            at: Instant::now(),
            line,
            flushed,
        });
    }

    /// Report a peer that falls behind reading its input: lines and bytes
    /// waiting, how old the oldest is, and whether writes still complete
    /// (the peer is busy) or none has for a while (it is not reading).
    fn report(&mut self, label: &str) {
        let now = Instant::now();
        let oldest = self
            .writing
            .map(|(at, _)| at)
            .or_else(|| self.queue.front().map(|queued| queued.at))
            .map(|at| now.saturating_duration_since(at));
        match self.lag.observe(now, oldest) {
            LagStep::Quiet => {}
            LagStep::Behind { oldest } => {
                let lines = self.queue.len() + usize::from(self.writing.is_some());
                let bytes = self.bytes + self.writing.map_or(0, |(_, bytes)| bytes);
                let behind_ms = oldest.as_millis() as u64;
                let written_since_report = self.written - self.written_at_report;
                self.written_at_report = self.written;
                let idle = self
                    .last_written
                    .map(|at| now.saturating_duration_since(at));
                let idle_ms = idle.map(|idle| idle.as_millis() as u64);
                if idle.is_none_or(|idle| idle >= REPORT_AFTER) {
                    tracing::error!(
                        plugin = %label,
                        lines,
                        bytes,
                        behind_ms,
                        ?idle_ms,
                        written_since_report,
                        "a peer is behind and is not reading its input"
                    );
                } else {
                    tracing::warn!(
                        plugin = %label,
                        lines,
                        bytes,
                        behind_ms,
                        ?idle_ms,
                        written_since_report,
                        "a peer is behind but still reading its input"
                    );
                }
            }
            LagStep::CaughtUp { after } => {
                self.written_at_report = self.written;
                tracing::warn!(
                    plugin = %label,
                    after_ms = after.as_millis() as u64,
                    "a peer caught up with its input"
                );
            }
        }
    }
}

/// Take one message from the broker. Returns true once nothing more will be
/// written after what is queued: a `Close`, or the broker dropped its sender.
fn accept(backlog: &mut WriterBacklog, message: Option<ConnectionOutbound>) -> bool {
    match message {
        Some(ConnectionOutbound::Send(line)) => backlog.push(line, None),
        Some(ConnectionOutbound::SendTracked(line, flushed)) => backlog.push(line, Some(flushed)),
        Some(ConnectionOutbound::Close) | None => return true,
    }
    false
}

async fn run_writer(
    label: &str,
    mut writer: Pin<Box<dyn AsyncWrite + Send + Unpin>>,
    mut rx: mpsc::UnboundedReceiver<ConnectionOutbound>,
) -> Result<(), WriterEnd> {
    let mut backlog = WriterBacklog::default();
    let mut closing = false;
    let mut lag_check = tokio::time::interval(LAG_CHECK);
    lag_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let Some(Queued { at, line, flushed }) = backlog.queue.pop_front() else {
            if closing {
                writer.flush().await.map_err(|_| WriterEnd::FlushIo)?;
                let _ = writer.shutdown().await;
                return Ok(());
            }
            tokio::select! {
                biased;
                _ = lag_check.tick() => backlog.report(label),
                message = rx.recv() => closing = accept(&mut backlog, message),
            }
            continue;
        };
        backlog.bytes -= line.len();
        backlog.writing = Some((at, line.len()));
        let write = async {
            writer
                .write_all(line.as_bytes())
                .await
                .map_err(|_| WriterEnd::WriteIo)?;
            writer.flush().await.map_err(|_| WriterEnd::FlushIo)
        };
        tokio::pin!(write);
        // Keep taking the broker's messages while the peer is slow, so the
        // backlog is visible to the lag report.
        loop {
            tokio::select! {
                biased;
                result = &mut write => {
                    result?;
                    break;
                }
                _ = lag_check.tick() => backlog.report(label),
                message = rx.recv(), if !closing => closing = accept(&mut backlog, message),
            }
        }
        backlog.writing = None;
        backlog.written += 1;
        backlog.last_written = Some(Instant::now());
        if let Some(flushed) = flushed {
            let _ = flushed.send(());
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
    use nefor_protocol::frame::ReaderEnd;
    use tokio::io::duplex;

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
                "faulty".into(),
                Box::pin(FaultWriter(flush)),
                rx,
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
        let handle = tokio::spawn(async move { run_writer("peer", Box::pin(server), rx).await });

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
    async fn writer_delivers_every_line_to_a_slow_consumer_then_closes() {
        const DISPLAY_EVENTS: usize = 1_536;

        // The tiny duplex capacity stalls the writer until the simulated TUI
        // starts reading. The queue has no cap, so nothing queued meanwhile
        // is lost and the connection stays up.
        let (client, server) = duplex(64);
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(async move { run_writer("tui", Box::pin(server), rx).await });

        tx.send(ConnectionOutbound::Send("ready_ok\n".into()))
            .unwrap();
        let mut replay = Vec::with_capacity(DISPLAY_EVENTS + 3);
        replay.push("sessions.replay.start\n".to_owned());
        for index in 0..DISPLAY_EVENTS {
            replay.push(format!("chat.message.append:{index}\n"));
        }
        replay.push("sessions.replay.end\n".to_owned());
        replay.push("sessions.resume_done\n".to_owned());
        for line in replay {
            tx.send(ConnectionOutbound::Send(line)).unwrap();
        }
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
