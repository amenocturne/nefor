use std::process::Stdio;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::{sleep_until, timeout, timeout_at};

use super::*;

fn effect() -> Map<String, Value> {
    Map::from_iter([("kind".into(), "fixture.effect".into())])
}

fn receipt(from: &str, id: u64, outcome: Value) -> String {
    Envelope::event(
        if from == "engine" {
            PluginName::engine()
        } else {
            PluginName::new(from).unwrap()
        },
        nefor_protocol::Timestamp::now(),
        json!({"kind": EXECUTOR_APPEND_OUTCOME, "request_id": id, "outcome": outcome})
            .as_object()
            .unwrap()
            .clone(),
    )
    .to_line()
}

#[test]
fn expired_attempt_does_not_settle_the_next_one() {
    let conn = ConnectionId::next();
    let other = ConnectionId::next();
    let mut matcher = AppendMatcher::new(conn);
    let now = Instant::now();
    let expires = now + Duration::from_secs(1);
    assert!(matches!(
        matcher.begin(effect(), now, now),
        Err(BeginError::Expired)
    ));
    matcher.begin(effect(), now, expires).unwrap();
    assert!(matches!(
        matcher.begin(effect(), now, expires),
        Err(BeginError::Pending)
    ));
    assert_eq!(matcher.disconnect(other, now), None);

    let late = receipt("engine", 1, json!({"kind":"appended","position":7}));
    let observed = matcher.observe(conn, &late, expires);
    assert_eq!(observed.delivery, None);
    assert_eq!(
        observed.settlement,
        Some(AppendOutcome::Unknown(UnknownReason::Deadline))
    );
    assert_eq!(matcher.expire(expires), None);

    matcher
        .begin(effect(), expires, expires + Duration::from_secs(1))
        .unwrap();
    let reject = receipt(
        "engine",
        2,
        json!({"kind":"rejected","reason":"invalid_request"}),
    );
    assert_eq!(matcher.observe(other, &reject, expires).settlement, None);
    assert_eq!(matcher.observe(conn, &late, expires).settlement, None);
    assert_eq!(
        matcher.observe(conn, &reject, expires).settlement,
        Some(AppendOutcome::Rejected("invalid_request".into()))
    );
    assert_eq!(matcher.observe(conn, &reject, expires).settlement, None);
    assert_eq!(matcher.disconnect(conn, expires), None);
    assert!(matches!(
        matcher.begin(effect(), now, expires),
        Err(BeginError::Closed)
    ));
}

// A controlled stdio endpoint: first read exactly one request, emit the
// supplied delivery/receipt frames, optionally close stdout, then fail if
// the client sends another request. All I/O and OS wait are real; the log
// position itself is checked against the real broker in broker.rs tests.
const ENDPOINT: &str = r#"
    mode=$1; shift
    IFS= read -r line || exit 91
    case "$line" in
        *'"kind":"engine.executor.append"'*'"request_id":1'*) ;;
        *) exit 92 ;;
    esac
    printf '%s\n' "$@"
    if [ "$mode" = eof ]; then exec 1>&-; fi
    if IFS= read -r line || [ -n "$line" ]; then exit 93; fi
    exit 23
"#;

async fn paired(mode: &str, replies: &[&str], budget: Duration) -> (AppendOutcome, Vec<String>) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", ENDPOINT, "append-fixture", mode])
        .args(replies)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let conn = ConnectionId::next();
    let mut matcher = AppendMatcher::new(conn);
    let now = Instant::now();
    let frame = matcher.begin(effect(), now, now + budget).unwrap();
    let deadline = matcher.deadline().unwrap().into();
    timeout_at(deadline, writer.write_all(frame.as_bytes()))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matcher.deadline().is_some(),
        "write success is not a receipt"
    );
    let mut deliveries = Vec::new();
    let outcome = loop {
        tokio::select! {
            biased;
            () = sleep_until(deadline) => break matcher.expire(Instant::now()).unwrap(),
            line = lines.next_line() => match line.unwrap() {
                Some(line) => {
                    let observed = matcher.observe(conn, &line, Instant::now());
                    deliveries.extend(observed.delivery.map(str::to_owned));
                    if let Some(outcome) = observed.settlement { break outcome; }
                }
                None => break matcher.disconnect(conn, Instant::now()).unwrap(),
            }
        }
    };
    assert_eq!(matcher.deadline(), None);
    // End the fixture explicitly. If a submission was emitted again (even a
    // partial frame), its OS exit will be 93 instead of the scripted 23.
    drop(writer);
    timeout(Duration::from_secs(5), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            let observed = matcher.observe(conn, &line, Instant::now());
            deliveries.extend(observed.delivery.map(str::to_owned));
            assert_eq!(observed.settlement, None);
        }
        assert_eq!(matcher.disconnect(conn, Instant::now()), None);
        assert_eq!(child.wait().await.unwrap().code(), Some(23));
    })
    .await
    .unwrap();
    (outcome, deliveries)
}

const FIRST: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.effect"}}"#;
const SECOND: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.other"}}"#;
const THIRD: &str = r#"{"type":"event","from":"worker","ts":"2026-12-02T00:00:00Z","body":{"kind":"fixture.later"}}"#;

#[tokio::test]
async fn owned_stdio_settles_receipt_apart_from_ordered_delivery() {
    let ok = json!({"kind":"appended","position":4});
    let wrong_sender = receipt("worker", 1, ok.clone());
    let wrong_id = receipt("engine", 2, ok.clone());
    let zero = receipt("engine", 1, json!({"kind":"appended","position":0}));
    let good = receipt("engine", 1, ok);
    let (outcome, deliveries) = paired(
        "normal",
        &[
            FIRST,
            &wrong_sender,
            &wrong_id,
            &zero,
            SECOND,
            &good,
            THIRD,
            &good,
        ],
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        outcome,
        AppendOutcome::Appended(NonZeroU64::new(4).unwrap())
    );
    assert_eq!(deliveries, [FIRST, SECOND, THIRD]);
}

#[tokio::test]
async fn owned_stdio_eof_without_receipt_is_unknown_without_retry() {
    let wrong = receipt("engine", 2, json!({"kind":"appended","position":4}));
    let (outcome, deliveries) =
        paired("eof", &[FIRST, &wrong, SECOND], Duration::from_secs(5)).await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Disconnected));
    assert_eq!(deliveries, [FIRST, SECOND]);
}

#[tokio::test]
async fn owned_stdio_open_without_receipt_hits_deadline_without_retry() {
    let (outcome, deliveries) = paired("silent", &[FIRST], Duration::from_secs(1)).await;
    assert_eq!(outcome, AppendOutcome::Unknown(UnknownReason::Deadline));
    assert_eq!(deliveries, [FIRST]);
}
