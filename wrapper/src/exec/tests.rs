use super::*;
use std::{os::unix::process::ExitStatusExt, path::Path, time::Duration};

/// A stand-in engine that never exits on its own and keeps a child in
/// its process group, as the engine keeps the Lua executor.
fn engine(dir: &Path) -> Child {
    tokio::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 60 & echo $! > \"$1\"; wait")
        .arg("engine")
        .arg(dir.join("child"))
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Plays the config: ready, then the shutdown it is asked for, then
/// `after_shutdown`.
async fn stop_twice(after_shutdown: &'static str) -> (ExitStatus, u8, libc::pid_t) {
    let dir = tempfile::tempdir().unwrap();
    let channel = dir.path().join("channel");
    let listener = UnixListener::bind(&channel).unwrap();
    let opts = Exec {
        json: false,
        screen: false,
        output_last_message: None,
        control_socket: Some(dir.path().join("control")),
        one_shot: false,
        prompt: None,
    };
    let input = Input::new(&opts).unwrap();
    let mut engine = engine(dir.path());
    let (stop, requests) = mpsc::unbounded_channel();
    let mut stops = Stops(requests);
    let config = async {
        let mut stream = UnixStream::connect(&channel).await.unwrap();
        stream.write_all(b"{\"type\":\"ready\"}\n").await.unwrap();
        stop.send(130).unwrap();
        let mut lines = BufReader::new(stream).lines();
        let shutdown = lines.next_line().await.unwrap().unwrap();
        assert_eq!(shutdown, r#"{"type":"shutdown"}"#);
        let open = if after_shutdown == "flush and close" {
            let writer = lines.get_mut().get_mut();
            writer.write_all(b"{\"type\":\"flushed\"}\n").await.unwrap();
            let receipt = lines.next_line().await.unwrap().unwrap();
            assert_eq!(receipt, r#"{"type":"flush_received"}"#);
            None
        } else {
            Some(lines)
        };
        // Let nefor settle into waiting before the second request.
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop.send(143).unwrap();
        open
    };
    let (result, _open) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            run(&listener, &opts, input, &mut stops, &mut engine),
            config
        )
    })
    .await
    .expect("a second stop request must end nefor");
    let (status, code) = result.unwrap();
    let child = std::fs::read_to_string(dir.path().join("child")).unwrap();
    (status, code, child.trim().parse().unwrap())
}

async fn assert_group_killed(child: libc::pid_t) {
    for _ in 0..100 {
        if !alive(child) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the engine's process group outlived nefor");
}

#[tokio::test]
async fn second_stop_kills_an_engine_that_never_flushes() {
    let (status, code, child) = stop_twice("never flush").await;
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert_eq!(code, 143);
    assert_group_killed(child).await;
}

#[tokio::test]
async fn second_stop_kills_an_engine_that_closed_the_channel_but_never_exits() {
    let (status, code, child) = stop_twice("flush and close").await;
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert_eq!(code, 143);
    assert_group_killed(child).await;
}

#[tokio::test]
async fn one_signal_during_a_one_shot_flush_lets_it_finish() {
    let dir = tempfile::tempdir().unwrap();
    let channel = dir.path().join("channel");
    let listener = UnixListener::bind(&channel).unwrap();
    let opts = Exec {
        json: false,
        screen: false,
        output_last_message: None,
        control_socket: Some(dir.path().join("control")),
        one_shot: true,
        prompt: Some("hi".into()),
    };
    let input = Input::new(&opts).unwrap();
    let done = dir.path().join("done");
    let mut engine = tokio::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("while [ ! -e \"$1\" ]; do sleep 0.05; done")
        .arg("engine")
        .arg(&done)
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (stop, requests) = mpsc::unbounded_channel();
    let mut stops = Stops(requests);
    let config = async {
        let stream = UnixStream::connect(&channel).await.unwrap();
        let mut lines = BufReader::new(stream).lines();
        let writer = lines.get_mut().get_mut();
        writer.write_all(b"{\"type\":\"ready\"}\n").await.unwrap();
        let prompt: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let finished = json!({"type":"turn_finished","request_id":prompt["request_id"],"status":"success","answer":"hi"});
        let writer = lines.get_mut().get_mut();
        writer
            .write_all(format!("{finished}\n").as_bytes())
            .await
            .unwrap();
        let shutdown = lines.next_line().await.unwrap().unwrap();
        assert_eq!(shutdown, r#"{"type":"shutdown"}"#);
        // Ctrl-C once while the journal flushes after the one-shot answer.
        stop.send(130).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let writer = lines.get_mut().get_mut();
        writer.write_all(b"{\"type\":\"flushed\"}\n").await.unwrap();
        let receipt = lines.next_line().await.unwrap().unwrap();
        assert_eq!(receipt, r#"{"type":"flush_received"}"#);
        std::fs::write(&done, "").unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            run(&listener, &opts, input, &mut stops, &mut engine),
            config
        )
    })
    .await
    .expect("the flush must finish");
    let (status, code) = result.unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(code, 0);
}
