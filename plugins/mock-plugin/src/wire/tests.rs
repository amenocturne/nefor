use super::*;

#[test]
fn parses_sender_and_body_ignoring_other_fields() {
    let incoming = parse_incoming(
        r#"{"type":"event","from":"engine","ts":"x","body":{"kind":"peer.x","n":1}}"#,
    )
    .expect("parsed");
    assert_eq!(incoming.from, "engine");
    assert_eq!(incoming.body["kind"], "peer.x");
}

#[test]
fn rejects_lines_without_sender_or_object_body() {
    assert!(parse_incoming(r#"{"body":{"kind":"x"}}"#).is_none());
    assert!(parse_incoming(r#"{"from":"a","body":"x"}"#).is_none());
    assert!(parse_incoming("not json").is_none());
    assert!(parse_incoming("[1]").is_none());
}
