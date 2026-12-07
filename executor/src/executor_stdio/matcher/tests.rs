use std::time::Duration;

use serde_json::json;

use nefor_protocol::executor_append::RawAppend;
use nefor_protocol::{Envelope, PluginName};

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
        matcher.begin(effect(), now, Some(now)),
        Err(BeginError::Expired)
    ));
    matcher.begin(effect(), now, Some(expires)).unwrap();
    assert!(matches!(
        matcher.begin(effect(), now, Some(expires)),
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
        .begin(effect(), expires, Some(expires + Duration::from_secs(1)))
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
        matcher.begin(effect(), now, Some(expires)),
        Err(BeginError::Closed)
    ));
}

#[test]
fn typed_raw_rejection_settles_only_a_matching_raw_request() {
    let conn = ConnectionId::next();
    let mut matcher = AppendMatcher::new(conn);
    let now = Instant::now();
    let deadline = now + Duration::from_secs(1);
    let rejected = |from, id| {
        receipt(
            from,
            id,
            json!({
                "kind": "raw_rejected", "error": "invalid_framing"
            }),
        )
    };
    matcher.begin(effect(), now, Some(deadline)).unwrap();
    assert_eq!(
        matcher
            .observe(conn, &rejected("engine", 1), now)
            .settlement,
        None
    );
    matcher.expire(deadline).unwrap();
    matcher
        .begin_operation(
            AppendOperation::Raw(RawAppend {
                payload: "a\\nb".into(),
                target: None,
            }),
            deadline,
            Some(deadline + Duration::from_secs(1)),
        )
        .unwrap();
    assert_eq!(
        matcher
            .observe(conn, &rejected("other", 2), deadline)
            .settlement,
        None
    );
    assert_eq!(
        matcher
            .observe(conn, &rejected("engine", 1), deadline)
            .settlement,
        None
    );
    assert_eq!(
        matcher
            .observe(conn, &rejected("engine", 2), deadline)
            .settlement,
        Some(AppendOutcome::RawRejected(AdmissionError::InvalidFraming))
    );
}
