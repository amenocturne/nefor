//! The terminal, and carrying lines between it and the config of a session. Both know what is in
//! them; here only a few are read, about the session itself.

use std::io;

use serde::Deserialize;
use tokio::io::{
    split, AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::task::{spawn_local, JoinError, JoinHandle};

/// The config wants another session after this one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    next_session: Session,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    /// The saved session to go on with, or none for a new one.
    pub(super) resume: Option<String>,
    pub(super) request_id: Option<String>,
}

/// Answers a [`Handoff`]. The config then ends the engine.
const ACCEPTED: &[u8] = b"{\"accepted\":true}\n";

/// The person has left, and the terminal is given back.
const QUIT: &[u8] = b"{\"frontend_quit\":true}\n";

#[derive(Debug, thiserror::Error)]
pub(crate) enum RelayError {
    #[error(transparent)]
    Join(#[from] JoinError),
    #[error("terminal: {0}")]
    Terminal(#[from] io::Error),
}

pub(super) struct Terminal {
    /// What the person did. Between two sessions it waits here.
    inputs: UnboundedReceiver<String>,
    display: UnboundedSender<Vec<u8>>,
    /// Gone once the terminal is given back.
    task: Option<JoinHandle<io::Result<()>>>,
}

impl Terminal {
    pub(super) fn open() -> Self {
        let (out, inputs) = unbounded_channel();
        let (display, incoming) = unbounded_channel();
        let task = spawn_local(nefor_tui::run(out, incoming));
        Self {
            inputs,
            display,
            task: Some(task),
        }
    }

    pub(super) async fn close(mut self) -> Result<(), RelayError> {
        drop(self.display);
        end_of(&mut self.task).await
    }
}

/// Wait until the terminal is given back. When this is dropped before, it can be called again.
async fn end_of(task: &mut Option<JoinHandle<io::Result<()>>>) -> Result<(), RelayError> {
    if let Some(running) = task {
        let ended = running.await;
        *task = None;
        ended??;
    }
    Ok(())
}

/// Carry lines until the config closes its end. The session it wants next comes into `next`.
pub(super) async fn relay(
    config: impl AsyncRead + AsyncWrite,
    terminal: &mut Terminal,
    next: &mut Option<Session>,
) -> Result<(), RelayError> {
    let (from_config, mut to_config) = split(config);
    let mut from_config = BufReader::new(from_config);
    let mut line = Vec::new();
    loop {
        // An answer that can't be written is no failure: then the end of the engine follows, and
        // says why.
        tokio::select! {
            // What was read of a line stays there when something else happens first.
            _ = from_config.read_until(b'\n', &mut line) => {
                if !line.ends_with(b"\n") {
                    return Ok(());
                }
                let line = std::mem::take(&mut line);
                if let Ok(handoff) = serde_json::from_slice::<Handoff>(&line) {
                    *next = Some(handoff.next_session);
                    let _ = to_config.write_all(ACCEPTED).await;
                } else {
                    let _ = terminal.display.send(line);
                }
            }
            input = terminal.inputs.recv(), if next.is_none() && terminal.task.is_some() => {
                if let Some(input) = input {
                    let _ = to_config.write_all(input.as_bytes()).await;
                } else {
                    end_of(&mut terminal.task).await?;
                    let _ = to_config.write_all(QUIT).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
