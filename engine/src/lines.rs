//! The lines a program reads and writes.

use std::{
    io,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    time::MissedTickBehavior,
};

use crate::{
    lag::{Lag, Report, REPORT_AFTER},
    protocol::ProcessName,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stream {
    /// Messages. Bytes that are no UTF-8 are an error.
    Stdout,
    /// Text for people. Bytes that are no UTF-8 are replaced.
    Stderr,
}

/// Pass on every line without its newline, also an empty one and a last one
/// that has none. Return at the end.
pub(crate) async fn read_lines(
    from: impl AsyncRead + Unpin,
    stream: Stream,
    mut pass_on: impl FnMut(String),
) -> io::Result<()> {
    let mut from = BufReader::with_capacity(64 * 1024, from);
    loop {
        let mut line = Vec::new();
        if from.read_until(b'\n', &mut line).await? == 0 {
            return Ok(());
        }
        if line.ends_with(b"\n") {
            line.pop();
        }
        pass_on(match String::from_utf8(line) {
            Ok(line) => line,
            Err(error) if stream == Stream::Stderr => {
                String::from_utf8_lossy(error.as_bytes()).into_owned()
            }
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        });
    }
}

/// A line for a program, and since when it waits.
pub(crate) struct Waiting {
    pub(crate) since: Instant,
    pub(crate) line: String,
}

/// Write the lines in order until their sender is gone, each with a newline.
/// Say in the log when the program does not take them.
pub(crate) async fn write_lines(
    program: &ProcessName,
    mut to: impl AsyncWrite + Unpin,
    mut lines: mpsc::UnboundedReceiver<Waiting>,
) -> io::Result<()> {
    let mut lag = Lag::default();
    let mut look = tokio::time::interval(Duration::from_millis(500));
    look.set_missed_tick_behavior(MissedTickBehavior::Delay);
    while let Some(Waiting { since, mut line }) = lines.recv().await {
        line.push('\n');
        let began = Instant::now();
        let write = async {
            to.write_all(line.as_bytes()).await?;
            to.flush().await
        };
        tokio::pin!(write);
        loop {
            tokio::select! {
                biased;
                written = &mut write => break written?,
                _ = look.tick() => {
                    let report = lag.check(Instant::now(), Some(since));
                    log_lag(program, report, 1 + lines.len(), began.elapsed());
                }
            }
        }
        if lines.is_empty() {
            log_lag(program, lag.check(Instant::now(), None), 0, Duration::ZERO);
        }
    }
    Ok(())
}

/// `writing` is how long the program has been taking the line it reads now.
fn log_lag(program: &ProcessName, report: Option<Report>, lines: usize, writing: Duration) {
    match report {
        None => {}
        Some(Report::Behind(waited)) if writing >= REPORT_AFTER => {
            tracing::error!(%program, lines, ?waited, "a program does not read its input");
        }
        Some(Report::Behind(waited)) => {
            tracing::warn!(%program, lines, ?waited, "a program is behind with its input");
        }
        Some(Report::CaughtUp(after)) => {
            tracing::warn!(%program, ?after, "a program has caught up with its input");
        }
    }
}
