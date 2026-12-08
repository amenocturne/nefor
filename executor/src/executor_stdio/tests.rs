use std::num::NonZeroU64;
use std::process::Stdio;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::process::Command;
use tokio::time::timeout;

use super::*;

const FIRST: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.effect"}}"#;
const SECOND: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.other"}}"#;
const THIRD: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.later"}}"#;

fn effect() -> Map<String, Value> {
    Map::from_iter([("kind".into(), "fixture.effect".into())])
}

fn receipt(from: &str, id: u64) -> String {
    json!({"type":"event", "ts":"2026-12-02T00:00:00Z", "from":from,
        "body":{"kind":"engine.executor.append_outcome", "request_id":id,
            "outcome":{"kind":"appended","position":4}}})
    .to_string()
}
// A controlled stdio endpoint: first read exactly one request, emit the
// supplied delivery/receipt frames, optionally close stdout, then fail if
// the client sends another request. All I/O and OS wait are real; the log
// position itself is checked against the real broker in broker.rs tests.
const ENDPOINT: &str = r#"
    mode=$1; shift
    trailing=""
    if [ "$mode" = normal ]; then trailing="$1"; shift; fi
    IFS= read -r line || exit 91
    case "$line" in
        *'"kind":"engine.executor.append"'*'"request_id":1'*) ;;
        *) exit 92 ;;
    esac
    if [ "$mode" = truncated ]; then printf %s "$1";
    elif [ "$#" -gt 0 ]; then printf '%s\n' "$@"; fi
    if [ "$mode" = eof ] || [ "$mode" = truncated ]; then exec 1>&-; fi
    if IFS= read -r line || [ -n "$line" ]; then exit 93; fi
    if [ -n "$trailing" ]; then printf '%s\n' "$trailing"; fi
    exit 23
"#;

async fn paired(
    mode: &str,
    replies: &[&str],
    budget: Duration,
    check_busy: bool,
) -> (AppendOutcome, Vec<String>, StdioEnd) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", ENDPOINT, "append-fixture", mode])
        .args(replies)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (driver, client, mut deliveries) = ExecutorStdio::new(
        Box::pin(child.stdout.take().unwrap()),
        Box::pin(child.stdin.take().unwrap()),
    );
    let run_client = async move {
        let mut lines = Vec::new();
        let deadline = Instant::now() + budget;
        let outcome = {
            let append = client.append(effect(), Some(deadline));
            tokio::pin!(append);
            if check_busy {
                // The peer emits FIRST only after reading the submission and
                // then keeps stdout open without issuing a valid receipt.
                let line = tokio::select! {
                    biased;
                    result = &mut append => panic!("settled before delivery: {result:?}"),
                    line = deliveries.recv() => line,
                };
                assert_eq!(line.as_deref(), Some(FIRST));
                lines.extend(line);
                assert!(matches!(
                    client.append(effect(), Some(deadline)).await,
                    Err(BeginError::Pending)
                ));
            }
            append.await.unwrap()
        };
        drop(client);
        while let Some(line) = deliveries.recv().await {
            lines.push(line);
        }
        (outcome, lines)
    };
    timeout(Duration::from_secs(8), async {
        let (end, (outcome, lines)) = tokio::join!(driver.run(), run_client);
        // Exit 23 means the peer saw one complete submission and no second
        // frame, not even a partial write. Its actual wait is separate.
        assert_eq!(child.wait().await.unwrap().code(), Some(23));
        (outcome, lines, end)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn owned_stdio_settles_receipt_apart_from_ordered_delivery() {
    let good = receipt("engine", 1);
    let wrong_sender = receipt("worker", 1);
    let wrong_id = receipt("engine", 2);
    let (outcome, deliveries, end) = paired(
        "normal",
        &[THIRD, FIRST, &wrong_sender, &wrong_id, SECOND, &good, &good],
        Duration::from_secs(5),
        false,
    )
    .await;
    assert_eq!(
        outcome,
        AppendOutcome::Appended(NonZeroU64::new(4).unwrap())
    );
    assert_eq!(deliveries, [FIRST, SECOND, THIRD]);
    assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)));
}

#[tokio::test]
async fn owned_stdio_quiet_peer_hits_deadline_without_retry() {
    let (outcome, deliveries, end) = paired("quiet", &[], Duration::from_secs(1), false).await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Deadline));
    assert!(deliveries.is_empty());
    assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)));
}

#[tokio::test]
async fn owned_stdio_delivers_while_receipt_missing_and_gates_second_request() {
    let wrong = receipt("engine", 2);
    let (outcome, deliveries, end) = paired(
        "missing",
        &[FIRST, &wrong, SECOND],
        Duration::from_secs(1),
        true,
    )
    .await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Deadline));
    assert_eq!(deliveries, [FIRST, SECOND]);
    assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)));
}

#[tokio::test]
async fn owned_stdio_eof_without_receipt_is_unknown_without_retry() {
    let (outcome, deliveries, end) =
        paired("eof", &[FIRST, SECOND], Duration::from_secs(5), false).await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Disconnected));
    assert_eq!(deliveries, [FIRST, SECOND]);
    assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)));
}

#[tokio::test]
async fn owned_stdio_eof_does_not_confirm_unterminated_receipt() {
    let (outcome, deliveries, end) = paired(
        "truncated",
        &[&receipt("engine", 1)],
        Duration::from_secs(5),
        false,
    )
    .await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Disconnected));
    assert!(deliveries.is_empty());
    assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)));
}

#[tokio::test]
async fn deadline_during_partial_write_retires_both_halves() {
    let (reader, _keep_open) = tokio::io::duplex(16);
    let (writer, mut peer) = tokio::io::duplex(16);
    let (driver, client, _deliveries) = ExecutorStdio::new(Box::pin(reader), Box::pin(writer));
    let run_client = async {
        let outcome = client
            .append(effect(), Some(Instant::now() + Duration::from_millis(100)))
            .await
            .unwrap();
        assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Deadline));
        assert!(matches!(
            client
                .append(effect(), Some(Instant::now() + Duration::from_secs(5)))
                .await,
            Err(BeginError::Closed)
        ));
    };
    let (end, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(driver.run(), run_client)
    })
    .await
    .unwrap();
    assert!(matches!(end, StdioEnd::WriteDeadline));
    let mut prefix = Vec::new();
    peer.read_to_end(&mut prefix).await.unwrap();
    assert_eq!(prefix.len(), 16);
    assert!(!prefix.contains(&10));
}

#[tokio::test]
async fn boot_seed_requires_a_matching_engine_receipt_and_never_resends() {
    use super::{drive_boot_request, BootReply, BootRequest, SeedOutcome, SeedReceipt};
    use std::num::NonZeroU64;
    use tokio::io::AsyncBufReadExt;

    for (id, through, reply_from_engine) in [(2, 1, true), (1, 0, true), (1, 1, false)] {
        let connection = ConnectionId::next();
        let (driver, peer) = tokio::io::duplex(128);
        let mut writer: BoxedWriter = Box::pin(driver);
        let mut peer = tokio::io::BufReader::new(peer);
        let (frames, mut rx) = mpsc::channel(1);
        let (reply, result) = oneshot::channel();
        let seed = BootRequest {
            id: NonZeroU64::new(1).unwrap(),
            line: "request\n".into(),
            reply: BootReply::Seed { through: 1, reply },
        };
        let exchange = async {
            let end = drive_boot_request(connection, seed, &mut writer, &mut rx).await;
            drop(writer);
            end
        };
        let observe = async {
            let mut line = String::new();
            peer.read_line(&mut line).await.unwrap();
            assert_eq!(line, "request\n");
            let receipt = SeedReceipt {
                request_id: NonZeroU64::new(id).unwrap(),
                outcome: SeedOutcome::Seeded { through },
            }
            .encode();
            let receipt = if reply_from_engine {
                receipt
            } else {
                receipt.replace("\"from\":\"engine\"", "\"from\":\"mock\"")
            };
            frames
                .send((connection, ConnectionInbound::Line(receipt)))
                .await
                .unwrap();
            line.clear();
            assert_eq!(peer.read_line(&mut line).await.unwrap(), 0);
        };
        let (end, ()) = tokio::join!(exchange, observe);
        assert!(matches!(end, Err(StdioEnd::BootProtocol)));
        assert!(result.await.is_err());
    }
}

#[tokio::test]
async fn boot_registration_receipt_requires_id_origin_and_operation() {
    use super::{
        drive_boot_request, BootReply, BootRequest, RegisterOutcome, RegisterReceipt, SeedOutcome,
        SeedReceipt,
    };
    use std::num::NonZeroU64;
    use tokio::io::AsyncBufReadExt;

    let id = NonZeroU64::MIN;
    let receipt = |request_id| {
        RegisterReceipt {
            request_id,
            outcome: RegisterOutcome::Refused {
                reason: "fixture refusal".into(),
            },
        }
        .encode()
    };
    for (line, expected) in [
        (receipt(id), true),
        (receipt(NonZeroU64::new(2).unwrap()), false),
        (
            receipt(id).replace("\"from\":\"engine\"", "\"from\":\"peer\""),
            false,
        ),
        (
            SeedReceipt {
                request_id: id,
                outcome: SeedOutcome::Unavailable,
            }
            .encode(),
            false,
        ),
    ] {
        let connection = ConnectionId::next();
        let (driver, peer) = tokio::io::duplex(128);
        let mut writer: BoxedWriter = Box::pin(driver);
        let mut peer = tokio::io::BufReader::new(peer);
        let (frames, mut rx) = mpsc::channel(1);
        let (reply, result) = oneshot::channel();
        let request = BootRequest {
            id,
            line: "register\n".into(),
            reply: BootReply::Register(reply),
        };
        let exchange = async {
            let end = drive_boot_request(connection, request, &mut writer, &mut rx).await;
            drop(writer);
            end
        };
        let observe = async {
            let mut observed = String::new();
            peer.read_line(&mut observed).await.unwrap();
            assert_eq!(observed, "register\n");
            frames
                .send((connection, ConnectionInbound::Line(line)))
                .await
                .unwrap();
            assert_eq!(peer.read_line(&mut observed).await.unwrap(), 0);
        };
        let (end, ()) = tokio::join!(exchange, observe);
        if expected {
            assert!(end.is_ok());
            assert!(
                matches!(result.await.unwrap(), RegisterOutcome::Refused { reason } if reason == "fixture refusal")
            );
        } else {
            assert!(matches!(end, Err(StdioEnd::BootProtocol)));
            assert!(result.await.is_err());
        }
    }
}

#[tokio::test]
async fn classification_does_not_occupy_the_ordinary_writer_and_cancel_is_correlated() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let (writer, peer) = tokio::io::duplex(8192);
    let (requests_tx, requests) = mpsc::channel(2);
    let (classifications, classify_requests) = mpsc::unbounded_channel();
    let client = AppendClient {
        requests: requests_tx,
        slot: Arc::new(Semaphore::new(1)),
        classifications,
    };
    let (deliveries, mut delivered) = delivery_queue();
    let (send_frames, frames) = mpsc::channel(8);
    let connection = ConnectionId::next();
    let fixture = async move {
        let mut lines = BufReader::new(peer).lines();
        let expires = Instant::now() + Duration::from_secs(5);
        let (cancel, mut reply) = client
            .classify(
                vec!["da".into(), "--read-only".into()],
                Duration::from_secs(5),
                vec![b'x', 0xff],
            )
            .unwrap();
        let classify: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            classify["body"],
            json!({"kind": classify::CLASSIFY,
            "request_id": 1, "argv": ["da", "--read-only"], "budget_ms": 5000, "stdin": [120,255]})
        );

        let wrong = json!({"type":"event", "from":"engine", "body": {
            "kind":classify::OUTCOME, "request_id":99, "outcome":{"status":"safe"}
        }})
        .to_string();
        send_frames
            .send((connection, ConnectionInbound::Line(wrong)))
            .await
            .unwrap();
        send_frames
            .send((connection, ConnectionInbound::Line(FIRST.into())))
            .await
            .unwrap();
        let append = client
            .submit(AppendOperation::Event(effect()), Some(expires))
            .unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        assert!(line.contains("engine.executor.append"));
        send_frames
            .send((connection, ConnectionInbound::Line(receipt("engine", 1))))
            .await
            .unwrap();
        assert!(matches!(
            append.await.unwrap(),
            Ok(AppendOutcome::Appended { .. })
        ));
        assert_eq!(delivered.recv().await.as_deref(), Some(FIRST));
        assert!(matches!(
            reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        cancel.send(()).unwrap();
        let line: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            line["body"],
            json!({"kind": classify::CANCEL, "request_id":2, "classification_id":1})
        );
        assert_eq!(
            reply.await.unwrap(),
            ClassificationOutcome::unavailable("classifier canceled")
        );
    };
    timeout(Duration::from_secs(6), async {
        let (end, ()) = tokio::join!(
            drive(
                connection,
                Box::pin(writer),
                (requests, classify_requests),
                deliveries,
                frames,
                true,
                None
            ),
            fixture
        );
        assert!(matches!(
            end,
            StdioEnd::Read(ReaderEnd::Eof) | StdioEnd::DeliveryClosed
        ));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_stalled_consumer_loses_no_frame_and_replies_still_settle() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    const FRAMES: usize = 5000;
    let (writer, peer) = tokio::io::duplex(8192);
    let (requests_tx, requests) = mpsc::channel(2);
    let (classifications, classify_requests) = mpsc::unbounded_channel();
    let client = AppendClient {
        requests: requests_tx,
        slot: Arc::new(Semaphore::new(1)),
        classifications,
    };
    let (deliveries, mut delivered) = delivery_queue();
    // The reader hands over one frame at a time, so every send below waits
    // until the driver has taken the previous frame off the pipe.
    let (send_frames, frames) = mpsc::channel(1);
    let connection = ConnectionId::next();
    let fixture = async move {
        let mut lines = BufReader::new(peer).lines();
        for _ in 0..FRAMES {
            send_frames
                .send((connection, ConnectionInbound::Line(FIRST.into())))
                .await
                .unwrap();
        }
        // Nothing has taken a frame yet. The reply to a request still
        // settles: receipts are matched by the driver, not queued behind
        // the frames waiting for the owner.
        let append = client
            .submit(
                AppendOperation::Event(effect()),
                Some(Instant::now() + Duration::from_secs(5)),
            )
            .unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        assert!(line.contains("engine.executor.append"));
        send_frames
            .send((connection, ConnectionInbound::Line(receipt("engine", 1))))
            .await
            .unwrap();
        assert!(matches!(
            append.await.unwrap(),
            Ok(AppendOutcome::Appended { .. })
        ));
        for _ in 0..FRAMES {
            assert_eq!(delivered.recv().await.as_deref(), Some(FIRST));
        }
        assert!(!delivered.is_closed(), "the backlog ended the connection");
        drop(send_frames);
        // Keep the consumer until the driver has seen EOF.
        delivered
    };
    timeout(Duration::from_secs(10), async {
        let (end, _delivered) = tokio::join!(
            drive(
                connection,
                Box::pin(writer),
                (requests, classify_requests),
                deliveries,
                frames,
                true,
                None
            ),
            fixture
        );
        assert!(matches!(end, StdioEnd::Read(ReaderEnd::Eof)), "{end:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_classifications_queue_until_broker_releases_the_slot() {
    let (to_peer, from_driver) = tokio::io::duplex(4096);
    let (to_driver, from_peer) = tokio::io::duplex(4096);
    let (driver, client, _deliveries) = ExecutorStdio::new(Box::pin(from_peer), Box::pin(to_peer));
    let (ready, ready_rx) = oneshot::channel();
    let (_boot, boot_rx) = mpsc::channel(1);
    let (_finished, finished_rx) = oneshot::channel();
    ready.send(()).unwrap();
    let mock = async move {
        let mut lines = tokio::io::BufReader::new(from_driver).lines();
        let mut to_driver = to_driver;
        assert_eq!(
            lines.next_line().await.unwrap().unwrap(),
            nefor_protocol::executor_boot::ready_line()
        );
        let accepted = json!({"type":"event", "from":"engine", "ts":"2026-12-02T00:00:00Z",
            "body":{"kind":"engine.executor.boot_accepted"}});
        to_driver
            .write_all(format!("{accepted}\n").as_bytes())
            .await
            .unwrap();
        let submit = |name: &str| {
            client
                .classify(vec![name.into()], Duration::from_secs(5), vec![1])
                .unwrap()
        };
        let (_cancel_first, first) = submit("first");
        let read = |line: String| serde_json::from_str::<Value>(&line).unwrap();
        let first_wire = read(lines.next_line().await.unwrap().unwrap());
        assert_eq!(first_wire["body"]["argv"], json!(["first"]));
        let (_cancel_second, second) = submit("second");
        assert!(
            timeout(Duration::from_millis(50), lines.next_line())
                .await
                .is_err(),
            "second classification was sent while the first was still in flight"
        );
        let outcome = |request: Value, status: &str| {
            let answer = json!({"type":"event", "from":"engine", "ts":"2026-12-02T00:00:00Z",
                "body":{"kind":classify::OUTCOME, "request_id":request["body"]["request_id"],
                        "outcome":{"status":status}}});
            format!("{answer}\n")
        };
        to_driver
            .write_all(outcome(first_wire, "safe").as_bytes())
            .await
            .unwrap();
        let second_wire = read(lines.next_line().await.unwrap().unwrap());
        assert_eq!(second_wire["body"]["argv"], json!(["second"]));
        to_driver
            .write_all(outcome(second_wire, "denied").as_bytes())
            .await
            .unwrap();
        assert_eq!(first.await.unwrap(), ClassificationOutcome::Safe);
        assert_eq!(second.await.unwrap(), ClassificationOutcome::Denied);
    };
    timeout(Duration::from_secs(8), async {
        tokio::join!(driver.run_config(ready_rx, boot_rx, finished_rx), mock);
    })
    .await
    .unwrap();
}
