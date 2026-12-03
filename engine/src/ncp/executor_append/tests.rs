use std::time::Duration;

use serde_json::json;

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
