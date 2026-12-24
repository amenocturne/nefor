//! A local line stream owned entirely by the Lua host, not a subprocess.
//!
//! `connect_unix_lines(path, on_line, on_closed)` returns `write(line)`, which
//! queues one line. A connection that can't be made or is lost is reported once,
//! to `on_closed` with the reason. Lines not yet sent by then are lost, and so
//! is a line written before Lua hears of it.
use std::{io, path::PathBuf, sync::Arc};

use mlua::{Function, Lua, Table};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
};

use super::process::{RuntimeCallback, RuntimeCallbackSender};

const PEER_CLOSED: &str = "peer closed";

pub(super) fn install(
    lua: &Lua,
    process: &Table,
    callbacks: RuntimeCallbackSender,
) -> mlua::Result<()> {
    process.set(
        "connect_unix_lines",
        lua.create_function(
            move |lua, (path, line, closed): (String, Function, Function)| {
                let line = Arc::new(lua.create_registry_value(line)?);
                let closed = Arc::new(lua.create_registry_value(closed)?);
                let callbacks = callbacks.clone();
                let (send, mut outbound) = mpsc::unbounded_channel::<Vec<u8>>();
                tokio::spawn(async move {
                    let run = async {
                        let stream = UnixStream::connect(PathBuf::from(path)).await?;
                        // No descriptor is passed to the broker or a helper. Process
                        // exit closes both halves, including on an uncatchable signal.
                        let (read, mut write) = stream.into_split();
                        let read = async {
                            let mut reader = BufReader::new(read);
                            loop {
                                let mut bytes = Vec::new();
                                let count = reader.read_until(b'\n', &mut bytes).await?;
                                if count == 0 {
                                    return Ok(());
                                }
                                if bytes.pop() != Some(b'\n') {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "unterminated line",
                                    ));
                                }
                                if bytes.last() == Some(&b'\r') {
                                    bytes.pop();
                                }
                                let text = String::from_utf8(bytes).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                                if callbacks
                                    .send(RuntimeCallback::ProcessLine {
                                        handler: Arc::clone(&line),
                                        line: text,
                                        stream: "Unix socket",
                                    })
                                    .is_err()
                                {
                                    return Ok(());
                                }
                            }
                        };
                        let write = async {
                            while let Some(bytes) = outbound.recv().await {
                                if write.write_all(&bytes).await.is_err() {
                                    // The peer has gone. The reader says so after
                                    // the last line the peer sent.
                                    break;
                                }
                            }
                            // A Lua caller that dropped its writer only reads;
                            // the connection lasts until the peer closes it.
                            std::future::pending::<io::Result<()>>().await
                        };
                        tokio::select! { result = read => result, result = write => result }
                    }
                    .await;
                    drop(outbound);
                    let reason = match run {
                        Ok(()) => PEER_CLOSED.to_owned(),
                        // Linux says this when the peer left lines unread.
                        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {
                            PEER_CLOSED.to_owned()
                        }
                        Err(error) => error.to_string(),
                    };
                    let _ = callbacks.send(RuntimeCallback::ProcessLine {
                        handler: closed,
                        line: reason,
                        stream: "Unix socket close",
                    });
                });
                lua.create_function(move |_, bytes: mlua::String| {
                    let bytes = bytes.as_bytes();
                    if !bytes.ends_with(b"\n") || bytes[..bytes.len() - 1].contains(&b'\n') {
                        return Ok((false, Some("expected one LF-terminated line")));
                    }
                    let _ = send.send(bytes.to_vec());
                    Ok((true, None))
                })
            },
        )?,
    )
}

#[cfg(test)]
mod tests;
