use nefor_lua_executor::{
    event_log::{LogEntry, Origin},
    newtypes::PluginName,
};

/// Saved sessions hold these lines.
#[test]
fn a_row_is_written_as_one_flat_object_and_reads_back() {
    let name = |name| PluginName::new(name).unwrap();
    for (origin, target, line) in [
        (
            Origin::Step,
            None,
            r#"{"ts":"2026-04-23T12:00:00.000Z","origin":"step","payload":"hi"}"#,
        ),
        (
            Origin::Plugin(name("mock-plugin")),
            Some(name("nefor-tui")),
            r#"{"ts":"2026-04-23T12:00:00.000Z","origin":"mock-plugin","target":"nefor-tui","payload":"hi"}"#,
        ),
    ] {
        let row = LogEntry {
            ts: "2026-04-23T12:00:00.000Z".into(),
            origin,
            target,
            payload: "hi".into(),
        };
        assert_eq!(serde_json::to_string(&row).unwrap(), line);
        let read: LogEntry = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), line);
    }
}
