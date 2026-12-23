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
mod tests {
    use super::*;
    use crate::lua::bindings::process::invoke_runtime_callback;
    use tokio::{
        io::AsyncReadExt,
        net::UnixListener,
        time::{timeout, Duration},
    };

    #[tokio::test]
    async fn unix_lines_preserve_fifo_and_report_eof_after_the_last_line() {
        timeout(Duration::from_secs(3), async {
            let dir = tempfile::tempdir_in(".").unwrap();
            // Relative socket paths avoid the Darwin limit for worktree paths.
            let path = std::path::Path::new(".").join(dir.path().file_name().unwrap()).join("sock");
            let listener = UnixListener::bind(&path).unwrap();
            let lua = Lua::new();
            let process = lua.create_table().unwrap();
            let (send, mut callbacks) = mpsc::unbounded_channel();
            install(&lua, &process, send).unwrap();
            lua.globals().set("process", process).unwrap();
            lua.globals().set("path", path.to_str().unwrap()).unwrap();
            lua.load(r#"
                seen = {}
                write = process.connect_unix_lines(path,
                    function(line) table.insert(seen, line) end,
                    function(reason) table.insert(seen, reason) end)
                assert(not write('not a complete line'))
                assert(not write('two\nlines\n'))
                assert(write('multibyte é\n'))
                assert(write('opening\n'))
                assert(write('handoff\n'))
            "#).exec().unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            socket.read_line(&mut line).await.unwrap();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(line, "multibyte é\nopening\nhandoff\n");
            socket.get_mut().write_all(b"input\naccepted\n").await.unwrap();
            drop(socket);
            for _ in 0..3 {
                invoke_runtime_callback(&lua, callbacks.recv().await.unwrap());
            }
            lua.load(r#"
                assert(#seen == 3 and seen[1] == 'input' and seen[2] == 'accepted' and seen[3] == 'peer closed')
                assert(write('after close\n'))
            "#).exec().unwrap();
        }).await.unwrap();
    }

    // Each write lands after the connection is lost and before Lua hears of it.
    #[tokio::test]
    async fn a_lost_connection_is_reported_once_with_its_reason() {
        timeout(Duration::from_secs(10), async {
            let dir = tempfile::tempdir_in(".").unwrap();
            let path = std::path::Path::new(".")
                .join(dir.path().file_name().unwrap())
                .join("sock");
            let lua = Lua::new();
            let process = lua.create_table().unwrap();
            let (send, mut callbacks) = mpsc::unbounded_channel();
            install(&lua, &process, send).unwrap();
            lua.globals().set("process", process).unwrap();
            lua.globals().set("path", path.to_str().unwrap()).unwrap();
            let connect = r#"
                seen = {}
                write = process.connect_unix_lines(path,
                    function(line) table.insert(seen, line) end,
                    function(reason) table.insert(seen, reason) end)
            "#;
            lua.load(connect).exec().unwrap();
            let closed = callbacks.recv().await.unwrap();
            lua.load("assert(write('too late\\n'))").exec().unwrap();
            invoke_runtime_callback(&lua, closed);
            lua.load("assert(#seen == 1 and seen[1]:find('No such file', 1, true), seen[1])")
                .exec()
                .unwrap();

            // More than the socket holds, so the peer leaves during a write.
            let listener = UnixListener::bind(&path).unwrap();
            for _ in 0..20 {
                lua.load(connect).exec().unwrap();
                lua.load("assert(write(('x'):rep(1024 * 1024) .. '\\n'))")
                    .exec()
                    .unwrap();
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.read_u8().await.unwrap();
                socket.write_all(b"last\n").await.unwrap();
                drop(socket);
                for _ in 0..2 {
                    invoke_runtime_callback(&lua, callbacks.recv().await.unwrap());
                }
                lua.load("assert(#seen == 2 and seen[1] == 'last' and seen[2] == 'peer closed', table.concat(seen, ','))")
                    .exec()
                    .unwrap();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn dropping_the_writer_keeps_reading_until_the_peer_closes() {
        timeout(Duration::from_secs(3), async {
            let dir = tempfile::tempdir_in(".").unwrap();
            let path = std::path::Path::new(".").join(dir.path().file_name().unwrap()).join("sock");
            let listener = UnixListener::bind(&path).unwrap();
            let lua = Lua::new();
            let process = lua.create_table().unwrap();
            let (send, mut callbacks) = mpsc::unbounded_channel();
            install(&lua, &process, send).unwrap();
            lua.globals().set("process", process).unwrap();
            lua.globals().set("path", path.to_str().unwrap()).unwrap();
            lua.load(r#"
                seen = {}
                process.connect_unix_lines(path,
                    function(line) table.insert(seen, line) end,
                    function(reason) table.insert(seen, reason) end)
                collectgarbage()
                collectgarbage()
            "#).exec().unwrap();
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            socket.write_all(b"interrupt\n").await.unwrap();
            drop(socket);
            for _ in 0..2 {
                invoke_runtime_callback(&lua, callbacks.recv().await.unwrap());
            }
            lua.load(r#"
                assert(#seen == 2 and seen[1] == 'interrupt' and seen[2] == 'peer closed', table.concat(seen, ','))
            "#).exec().unwrap();
        }).await.unwrap();
    }
}
