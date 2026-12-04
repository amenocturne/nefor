//! A local line stream owned entirely by the Lua host, not a subprocess.
use std::{io, path::PathBuf, sync::Arc};

use crate::ncp::connection::MAX_LINE_BYTES as MAX_FRAME_BYTES;
use mlua::{Function, Lua, Table};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
};

use super::process::{RuntimeCallback, RuntimeCallbackSender};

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
                                let count = (&mut reader)
                                    .take(MAX_FRAME_BYTES as u64)
                                    .read_until(b'\n', &mut bytes)
                                    .await?;
                                if count == 0 {
                                    return Ok(());
                                }
                                if bytes.pop() != Some(b'\n') {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "unterminated or oversized line",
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
                                write.write_all(&bytes).await?;
                            }
                            Ok::<(), io::Error>(())
                        };
                        tokio::select! { result = read => result, result = write => result }
                    }
                    .await;
                    drop(outbound);
                    let reason = match run {
                        Ok(()) => "peer closed".to_owned(),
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
                    if bytes.len() > MAX_FRAME_BYTES
                        || !bytes.ends_with(b"\n")
                        || bytes[..bytes.len() - 1].contains(&b'\n')
                    {
                        return Ok((false, Some("expected one bounded LF-terminated line")));
                    }
                    let queued = send.send(bytes.to_vec()).is_ok();
                    Ok((queued, (!queued).then_some("socket closed")))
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
                assert(write('opening\n'))
                assert(write('handoff\n'))
            "#).exec().unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(line, "opening\nhandoff\n");
            socket.get_mut().write_all(b"input\naccepted\n").await.unwrap();
            drop(socket);
            for _ in 0..3 {
                invoke_runtime_callback(&lua, callbacks.recv().await.unwrap());
            }
            lua.load(r#"
                assert(#seen == 3 and seen[1] == 'input' and seen[2] == 'accepted' and seen[3] == 'peer closed')
                assert(not write('after close\n'))
            "#).exec().unwrap();
        }).await.unwrap();
    }
}
