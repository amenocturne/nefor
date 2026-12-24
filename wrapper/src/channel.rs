//! One config connection. Display and input frames stay opaque to the wrapper.
use crate::{Handoff, Session};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{future::Future, io};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

const ACK: &[u8] = b"{\"accepted\":true}\n";
const QUIT: &[u8] = b"{\"frontend_quit\":true}\n";

// Only socket reads can be interrupted mid-frame. read_until keeps the
// prefix in line; finish each selected write before accepting another frame.
pub(crate) async fn relay(
    engine: impl AsyncRead + AsyncWrite + Unpin,
    inputs: &mut mpsc::UnboundedReceiver<impl serde::Serialize>,
    display: &mpsc::UnboundedSender<Value>,
    frontend_exited: impl Future<Output = Result<()>>,
    accepted: &mut Option<Session>,
) -> Result<()> {
    let (read, mut write) = tokio::io::split(engine);
    let mut incoming = BufReader::new(read);
    let mut line = Vec::new();
    tokio::pin!(frontend_exited);
    let mut done = false;
    loop {
        tokio::select! {
            status = &mut frontend_exited, if accepted.is_some() => {
                *accepted = None;
                return status;
            }
            read = incoming.read_until(b'\n', &mut line) => {
                read?;
                if line.is_empty() { return Ok(()); }
                ensure!(line.last() == Some(&b'\n'), "incomplete engine frame");
                let body: Value = serde_json::from_slice(&line)?;
                line.clear();
                if body.get("next_session").is_some() {
                    ensure!(!done, "handoff after terminal exit");
                    ensure!(accepted.is_none(), "duplicate session handoff");
                    let handoff: Handoff = serde_json::from_value(body)?;
                    tokio::select! {
                        status = &mut frontend_exited => return status,
                        result = write.write_all(ACK) => result?,
                    }
                    *accepted = Some(handoff.next_session);
                } else if !done {
                    // The terminal can close display before its final input drains.
                    let _ = display.send(body);
                }
            }
            input = inputs.recv(), if !done && accepted.is_none() => {
                if let Some(input) = input {
                    write.write_all(&nefor_tui::encode_input(input)?).await?;
                } else {
                    frontend_exited.as_mut().await?;
                    done = true;
                    if let Err(error) = write.write_all(QUIT).await {
                        if error.kind() != io::ErrorKind::BrokenPipe { return Err(error.into()); }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
