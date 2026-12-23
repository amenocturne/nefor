use nefor::bus::{
    connection::{run_reader, run_writer_observed, ConnectionOutbound},
    spawn_process,
    transport::Transport,
    Broker, ProcessSpec, TerminalMode,
};
use nefor::bus::{
    control::ProcessName,
    frame::{ConnectionId, ConnectionInbound, ReaderEnd},
};
use serde_json::{json, Value};
use std::pin::Pin;
use tokio::{
    io::{self, duplex, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines},
    sync::{mpsc, oneshot},
    time::{timeout, Duration},
};

struct Client(Lines<BufReader<io::DuplexStream>>, io::DuplexStream);

impl Client {
    fn pair() -> (Broker, Self) {
        let (tx, r) = io::duplex(128);
        let (w, rx) = io::duplex(128);
        let broker = Broker::from_transport(
            Transport {
                stderr: None,
                group: None,
                reader: Box::pin(r),
                writer: Box::pin(w),
                exit: Box::pin(std::future::pending()),
            },
            ProcessName::new("initial").unwrap(),
        );
        (broker, Self(BufReader::new(rx).lines(), tx))
    }

    async fn send(&mut self, value: Value) {
        self.1
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn frame(&mut self) -> Value {
        let line = self.0.next_line().await.unwrap().expect("bus frame");
        serde_json::from_str(&line).unwrap()
    }
}

#[tokio::test]
async fn positioned_reads_replay_entries_and_continue_live() {
    timeout(Duration::from_secs(2), async {
        let (broker, mut client) = Client::pair();
        let running = tokio::spawn(broker.run());
        client
            .send(json!({"op":"read_from","request_id":1,"position":1}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"reading","request_id":1,"through":0})
        );
        client
            .send(json!({"op":"publish","request_id":2,"batch":["not JSON",""]}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"published","request_id":2,"through":2})
        );
        let first = client.frame().await;
        let second = client.frame().await;
        assert_eq!(first, json!({"op":"entry","position":1,"row":"not JSON"}));
        assert_eq!(second, json!({"op":"entry","position":2,"row":""}));
        client
            .send(json!({"op":"read_from","request_id":1,"position":2}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"reading","request_id":1,"through":2})
        );
        assert_eq!(client.frame().await, second);
        client
            .send(json!({"op":"read_from","request_id":2,"position":1}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"reading","request_id":2,"through":2})
        );
        assert_eq!(client.frame().await, first);
        assert_eq!(client.frame().await, second);
        client
            .send(json!({"op":"publish","request_id":3,"batch":[]}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"published","request_id":3,"through":2})
        );
        client
            .send(json!({"op":"publish","request_id":4,"batch":["c","d"]}))
            .await;
        assert_eq!(
            client.frame().await,
            json!({"op":"published","request_id":4,"through":4})
        );
        for (position, row) in (3..=4).zip(["c", "d"]) {
            let expected = json!({"op":"entry","position":position,"row":row});
            assert_eq!(client.frame().await, expected);
        }
        client.send(json!({"op":"exit","code":7})).await;
        assert_eq!(running.await.unwrap().unwrap(), 7);
        assert!(
            client.0.next_line().await.unwrap().is_none(),
            "exit has no receipt"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn close_input_keeps_final_output_before_real_exit() {
    timeout(Duration::from_secs(2), async {
        let (broker, mut client) = Client::pair();
        let running = tokio::spawn(broker.run());
        client.send(json!({"op":"read_from","request_id":1,"position":1})).await;
        assert_eq!(client.frame().await["op"], "reading");
        client.send(json!({"op":"spawn","request_id":2,"peer":"initial","command":["sh","-c","while IFS= read -r line; do printf '%s\\n' \"$line\"; done; printf 'eof\\n'; exit 9"],"foreground":false})).await;
        assert_eq!(client.frame().await, json!({"op":"process_result","request_id":2,"error":null}));
        client.send(json!({"op":"deliver","request_id":3,"peer":"initial","lines":["a","","b\r\r"]})).await;
        assert_eq!(client.frame().await, json!({"op":"process_result","request_id":3,"error":null}));
        client.send(json!({"op":"close_input","request_id":4,"peer":"initial"})).await;
        let mut lines = Vec::new();
        let mut admitted = false;
        loop {
            let frame = client.frame().await;
            if frame["op"] == "process_result" {
                assert_eq!(frame, json!({"op":"process_result","request_id":4,"error":null}));
                admitted = true;
                continue;
            }
            assert_eq!(frame["through"], 0, "process facts are not bus rows");
            let obs = &frame["observation"];
            match obs["kind"].as_str().unwrap() {
                "stdout" => lines.extend(obs["lines"].as_array().unwrap().iter().cloned()),
                "exit" => { assert_eq!(obs["outcome"], json!({"kind":"exit_code","code":9})); break; }
                _ => panic!("unexpected observation: {obs}"),
            }
        }
        assert!(admitted);
        assert_eq!(lines, ["a", "", "b\r\r", "eof"]);
        assert!(!running.is_finished(), "a process exit must not end the engine");
        client.send(json!({"op":"exit","code":0})).await;
        assert_eq!(running.await.unwrap().unwrap(), 0);
    }).await.unwrap();
}

#[tokio::test]
async fn writer_reports_write_and_flush_failures_once() {
    struct FaultWriter(bool);
    impl AsyncWrite for FaultWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            bytes: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(if self.0 {
                Ok(bytes.len())
            } else {
                Err(std::io::Error::other("write failed"))
            })
        }
        fn poll_flush(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("flush failed")))
        }
        fn poll_shutdown(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }
    for flush in [false, true] {
        let (tx, rx) = mpsc::unbounded_channel();
        let (notices, mut got) = mpsc::unbounded_channel();
        let (failure, outcome) = oneshot::channel();
        tx.send(ConnectionOutbound::Send("message\n".into()))
            .unwrap();
        run_writer_observed(
            ConnectionId::next(),
            "faulty".into(),
            Box::pin(FaultWriter(flush)),
            rx,
            failure,
            notices,
        )
        .await;
        got.recv().await.unwrap();
        let fault = outcome.await.unwrap();
        assert_eq!(fault.phase(), if flush { "flush" } else { "write" });
        assert!(got.recv().await.is_none());
        assert!(tx.send(ConnectionOutbound::Send("late\n".into())).is_err());
    }
}

#[tokio::test]
async fn reader_emits_lines_verbatim() {
    let (mut client, server) = duplex(1024);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = ConnectionId::next();
    let handle = tokio::spawn(run_reader(id, Box::pin(server), tx));

    client.write_all(b"hello world\n").await.unwrap();
    drop(client);

    let (got_id, msg) = rx.recv().await.expect("message");
    assert_eq!(got_id, id);
    match msg {
        ConnectionInbound::Line(s) => assert_eq!(s, "hello world"),
        other => panic!("expected line, got {other:?}"),
    }

    let (_, closed) = rx.recv().await.expect("close");
    assert!(
        matches!(
            closed,
            ConnectionInbound::Closed {
                reason: ReaderEnd::Eof
            }
        ),
        "got {closed:?}"
    );
    handle.await.unwrap();
}

#[tokio::test]
async fn reader_keeps_empty_lines_and_unterminated_output() {
    let (mut client, server) = duplex(1024);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = ConnectionId::next();
    let handle = tokio::spawn(run_reader(id, Box::pin(server), tx));

    client.write_all(b"\n\nonly\n\nlast\r").await.unwrap();
    drop(client);

    for expected in ["", "", "only", "", "last\r"] {
        let (_, msg) = rx.recv().await.expect("message");
        assert!(matches!(msg, ConnectionInbound::Line(s) if s == expected));
    }

    let (_, closed) = rx.recv().await.expect("close");
    assert!(matches!(
        closed,
        ConnectionInbound::Closed {
            reason: ReaderEnd::Eof
        }
    ));
    handle.await.unwrap();
}

#[tokio::test]
async fn spawn_process_executes_declared_command_without_a_layout_root() {
    let spec = ProcessSpec {
        name: ProcessName::new("step").expect("valid"),
        terminal: TerminalMode::Detached,
        command: vec!["echo".into()],
    };
    assert!(spawn_process(&spec).is_ok());
}

async fn start_child(
    script: &str,
) -> (
    Client,
    tokio::task::JoinHandle<Result<i32, nefor::bus::BrokerError>>,
) {
    let (broker, mut client) = Client::pair();
    let running = tokio::spawn(broker.run());
    client
        .send(json!({"op":"read_from","request_id":1,"position":1}))
        .await;
    assert_eq!(client.frame().await["op"], "reading");
    client.send(json!({"op":"spawn","request_id":2,"peer":"child","command":["sh","-c",script],"foreground":false})).await;
    assert_eq!(
        client.frame().await,
        json!({"op":"process_result","request_id":2,"error":null})
    );
    (client, running)
}

#[tokio::test]
async fn stdout_fault_closes_input_and_stderr_drains_before_exit() {
    timeout(Duration::from_secs(2), async {
        let (mut client, running) =
            start_child(r"printf '\377\n'; read -r line || printf 'closed\n\ntail' >&2").await;
        let fault = client.frame().await;
        assert_eq!(fault["observation"]["reason"]["kind"], "invalid_utf8");
        for line in ["closed\n", "\n", "tail"] {
            assert_eq!(
                client.frame().await["observation"],
                json!({"kind":"stderr","peer":"child","line":line})
            );
        }
        assert_eq!(
            client.frame().await["observation"]["outcome"]["kind"],
            "clean_exit"
        );
        client.send(json!({"op":"exit","code":0})).await;
        assert_eq!(running.await.unwrap().unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kill_reaches_the_process_group_after_input_closes() {
    timeout(Duration::from_secs(2), async {
        let (mut client, running) = start_child("sleep 5 & echo ready; wait").await;
        assert_eq!(
            client.frame().await["observation"]["lines"],
            json!(["ready"])
        );
        for op in ["close_input", "kill"] {
            client
                .send(json!({"op":op,"request_id":3,"peer":"child"}))
                .await;
            assert_eq!(
                client.frame().await,
                json!({"op":"process_result","request_id":3,"error":null})
            );
        }
        assert_eq!(
            client.frame().await["observation"]["outcome"],
            json!({"kind":"signal","signal":9})
        );
        client
            .send(json!({"op":"kill","request_id":4,"peer":"child"}))
            .await;
        assert_eq!(client.frame().await["error"]["kind"], "unavailable");
        client.send(json!({"op":"exit","code":0})).await;
        assert_eq!(running.await.unwrap().unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stderr_delivers_invalid_bytes_as_replacement_characters_and_keeps_reading() {
    timeout(Duration::from_secs(2), async {
        let (mut client, running) =
            start_child(r"printf 'bad:\377\n' >&2; printf 'next\nlast\ntail' >&2").await;
        for line in ["bad:\u{fffd}\n", "next\n", "last\n", "tail"] {
            assert_eq!(
                client.frame().await["observation"],
                json!({"kind":"stderr","peer":"child","line":line})
            );
        }
        assert_eq!(
            client.frame().await["observation"]["outcome"]["kind"],
            "clean_exit"
        );
        client.send(json!({"op":"exit","code":0})).await;
        assert_eq!(running.await.unwrap().unwrap(), 0);
    })
    .await
    .unwrap();
}
