//! `nefor.process.connect_unix_lines`: lines over a Unix socket.
//!
//! `connect_unix_lines(path, on_line, on_closed)` returns `write(line)`, which
//! queues one line and returns true, or nil and the reason. A connection that
//! can't be made or is lost is reported once, to `on_closed` with the reason.
//! Lines not yet sent by then are lost, and so is a line written before Lua
//! hears of it.

use std::{convert::Infallible, io, path::PathBuf, sync::Arc};

use mlua::{Function, Lua, Table};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{
        unix::{OwnedReadHalf, OwnedWriteHalf},
        UnixStream,
    },
    sync::mpsc,
};

use super::Callback;

const PEER_CLOSED: &str = "peer closed";

pub(super) fn install(
    lua: &Lua,
    process: &Table,
    callbacks: mpsc::UnboundedSender<Callback>,
) -> mlua::Result<()> {
    let connect = move |lua: &Lua, (path, on_line, on_closed): (String, Function, Function)| {
        let on_line = Arc::new(lua.create_registry_value(on_line)?);
        let on_closed = Arc::new(lua.create_registry_value(on_closed)?);
        let callbacks = callbacks.clone();
        let (send, lines) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let pass_on = |line| {
                callbacks.send(Callback::Line {
                    handler: Arc::clone(&on_line),
                    line,
                    name: "Unix socket",
                })
            };
            let ended = carry(PathBuf::from(path), lines, |line| pass_on(line).is_ok()).await;
            let reason = match ended {
                Ok(()) => PEER_CLOSED.to_owned(),
                // Linux says this when the peer left lines unread.
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {
                    PEER_CLOSED.to_owned()
                }
                Err(error) => error.to_string(),
            };
            let _ = callbacks.send(Callback::Line {
                handler: on_closed,
                line: reason,
                name: "Unix socket close",
            });
        });
        lua.create_function(move |_, line: mlua::String| {
            let line = line.as_bytes();
            if !line.ends_with(b"\n") || line[..line.len() - 1].contains(&b'\n') {
                return Ok(Err("expected one LF-terminated line"));
            }
            let _ = send.send(line.to_vec());
            Ok(Ok(true))
        })
    };
    process.set("connect_unix_lines", lua.create_function(connect)?)
}

/// Carry lines both ways until the peer closes or `pass_on` says to stop.
async fn carry(
    path: PathBuf,
    lines: mpsc::UnboundedReceiver<Vec<u8>>,
    pass_on: impl Fn(String) -> bool,
) -> io::Result<()> {
    let (from, to) = UnixStream::connect(path).await?.into_split();
    tokio::select! {
        result = read(from, pass_on) => result,
        never = write(to, lines) => match never {},
    }
}

async fn read(from: OwnedReadHalf, pass_on: impl Fn(String) -> bool) -> io::Result<()> {
    let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
    let mut from = BufReader::new(from);
    loop {
        let mut line = Vec::new();
        if from.read_until(b'\n', &mut line).await? == 0 {
            return Ok(());
        }
        if line.pop() != Some(b'\n') {
            return Err(invalid("unterminated line".into()));
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let line = String::from_utf8(line).map_err(|error| invalid(error.to_string()))?;
        if !pass_on(line) {
            return Ok(());
        }
    }
}

/// Never ends by itself, neither when the peer is gone nor when the config has
/// dropped its writer and only listens. The reader ends the connection, after
/// the last line the peer sent.
async fn write(mut to: OwnedWriteHalf, mut lines: mpsc::UnboundedReceiver<Vec<u8>>) -> Infallible {
    while let Some(line) = lines.recv().await {
        if to.write_all(&line).await.is_err() {
            break;
        }
    }
    std::future::pending().await
}
