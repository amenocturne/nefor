//! What a command prints: all of it for the result, and what is new for those who watch.

use std::io;
use std::os::fd::AsRawFd;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;
use tokio::time::{interval, MissedTickBehavior};

use crate::Call;

/// How often those who watch are told. It limits their lines, however fast a command prints.
const LIVE_INTERVAL: Duration = Duration::from_millis(200);
/// How much they get at once.
const LIVE_BYTES: usize = 16 * 1024;

/// Reads what a command prints until it has ended, which the drop of the sender of `ended`
/// says. Others that it has started can go on printing there, and nobody reads that. Gives the
/// text for the result: all of it, or its start and its end if it has more than `most` bytes.
pub(crate) async fn follow(
    pipe: Option<impl AsyncRead + AsRawFd + Unpin>,
    name: &str,
    call: &Call,
    most: usize,
    mut ended: watch::Receiver<()>,
) -> io::Result<String> {
    let Some(mut pipe) = pipe else {
        return Ok(String::new());
    };
    let mut kept = Kept::new(most);
    let mut live = Live::default();
    let mut chunk = vec![0; 8 * 1024];
    let mut ticks = interval(LIVE_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            size = pipe.read(&mut chunk) => {
                let printed = &chunk[..size?];
                if printed.is_empty() {
                    break;
                }
                kept.push(printed);
                live.push(printed);
            }
            _ = ticks.tick() => live.report(name, call),
            _ = ended.changed() => {
                let mut rest = Vec::new();
                let size = unread(&pipe)?;
                pipe.take(size).read_to_end(&mut rest).await?;
                kept.push(&rest);
                live.push(&rest);
                break;
            }
        }
    }
    live.report(name, call);
    if !live.unfinished.is_empty() {
        call.stream(name, text(&live.unfinished), 0);
    }
    Ok(kept.into_text())
}

/// How many bytes are in the pipe now.
fn unread(pipe: &impl AsRawFd) -> io::Result<u64> {
    let mut size: libc::c_int = 0;
    // SAFETY: the pipe is open, and the call writes one number to where `size` is.
    let status = unsafe { libc::ioctl(pipe.as_raw_fd(), libc::FIONREAD, &mut size) };
    if status < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(size as u64)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Gives the number of bytes it took away.
fn keep_end(bytes: &mut Vec<u8>, length: usize) -> u64 {
    let excess = bytes.len().saturating_sub(length);
    bytes.drain(..excess);
    excess as u64
}

/// The start and the end of the output.
struct Kept {
    most_start: usize,
    most_end: usize,
    start: Vec<u8>,
    end: Vec<u8>,
    omitted: u64,
}

impl Kept {
    fn new(most: usize) -> Self {
        Self {
            most_start: most / 2,
            most_end: most - most / 2,
            start: Vec::new(),
            end: Vec::new(),
            omitted: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let room = self.most_start - self.start.len();
        let (start, end) = bytes.split_at(room.min(bytes.len()));
        self.start.extend(start);
        self.end.extend(end);
        // Not every time, because it moves all the bytes.
        if self.end.len() > 2 * self.most_end {
            self.omitted += keep_end(&mut self.end, self.most_end);
        }
    }

    fn into_text(mut self) -> String {
        self.omitted += keep_end(&mut self.end, self.most_end);
        let mut bytes = self.start;
        if self.omitted > 0 {
            let omitted = format!("\n[... {} bytes of output omitted ...]\n", self.omitted);
            bytes.extend(omitted.as_bytes());
        }
        bytes.extend(self.end);
        text(&bytes)
    }
}

/// What has not been reported yet.
#[derive(Default)]
struct Live {
    /// The start of a character whose end is still to come.
    unfinished: Vec<u8>,
    new: Vec<u8>,
    skipped: u64,
}

impl Live {
    fn push(&mut self, bytes: &[u8]) {
        self.new.extend(bytes);
        if self.new.len() > 2 * LIVE_BYTES {
            self.skipped += keep_end(&mut self.new, LIVE_BYTES);
        }
    }

    fn report(&mut self, name: &str, call: &Call) {
        self.skipped += keep_end(&mut self.new, LIVE_BYTES);
        let skipped = std::mem::take(&mut self.skipped);
        let mut report = String::new();
        if skipped > 0 {
            report = text(&std::mem::take(&mut self.unfinished));
            report += &format!("[... {skipped} bytes skipped in live output ...]\n");
        }
        let mut bytes = std::mem::take(&mut self.unfinished);
        bytes.append(&mut self.new);
        self.unfinished = bytes.split_off(bytes.len() - unfinished_length(&bytes));
        report += &text(&bytes);
        if !report.is_empty() {
            call.stream(name, report, skipped);
        }
    }
}

/// How many bytes at the end begin a character without ending it.
fn unfinished_length(bytes: &[u8]) -> usize {
    let last = bytes.utf8_chunks().last();
    let invalid = last.map_or(&[][..], |chunk| chunk.invalid());
    match std::str::from_utf8(invalid) {
        Err(error) if error.error_len().is_none() => invalid.len(),
        _ => 0,
    }
}
