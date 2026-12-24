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
