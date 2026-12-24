//! Messages on the socket between the engine and its client, one JSON line
//! each. Both ends use this.

use std::io;

use serde::{de::DeserializeOwned, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};

pub struct MessageReader<R> {
    from: BufReader<R>,
    line: Vec<u8>,
}

impl<R: AsyncRead + Unpin> MessageReader<R> {
    pub fn new(from: R) -> Self {
        Self {
            from: BufReader::with_capacity(64 * 1024, from),
            line: Vec::new(),
        }
    }

    /// The next message, or nothing at the end. A last line without a newline
    /// was cut off, so it does not count. After an error of the kind
    /// `InvalidData`, the message after the bad one can still be read.
    pub async fn next<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        self.line.clear();
        self.from.read_until(b'\n', &mut self.line).await?;
        if !self.line.ends_with(b"\n") {
            return Ok(None);
        }
        match serde_json::from_slice(&self.line) {
            Ok(message) => Ok(Some(message)),
            Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        }
    }
}

/// A message to write, and whom to tell once it is written.
pub struct Outbound<T> {
    pub message: T,
    pub written: Option<oneshot::Sender<()>>,
}

/// Write the messages in order until all their senders are gone.
pub async fn write_messages<T: Serialize>(
    mut to: impl AsyncWrite + Unpin,
    mut messages: mpsc::UnboundedReceiver<Outbound<T>>,
) -> io::Result<()> {
    while let Some(Outbound { message, written }) = messages.recv().await {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        to.write_all(&line).await?;
        to.flush().await?;
        if let Some(written) = written {
            let _ = written.send(());
        }
    }
    Ok(())
}
