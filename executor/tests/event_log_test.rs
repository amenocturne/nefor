use nefor_lua_executor::{
    event_log::{LogEntry, Origin},
    newtypes::PluginName,
};

fn mk_plugin(name: &str) -> PluginName {
    PluginName::new(name).expect("valid plugin name")
}

#[test]
fn origin_plugin_serializes_as_plain_string() {
    let entry = LogEntry {
        ts: "2026-04-23T12:00:00.000Z".into(),
        origin: Origin::Plugin(mk_plugin("mock-plugin")),
        target: None,
        payload: "hi".into(),
    };
    let line = serde_json::to_string(&entry).expect("serialize");
    assert!(
        line.contains(r#""origin":"mock-plugin""#),
        "plugin origin should be a bare string: {line}"
    );
}

#[test]
fn origin_step_serializes_as_literal_step() {
    let entry = LogEntry {
        ts: "2026-04-23T12:00:00.000Z".into(),
        origin: Origin::Step,
        target: None,
        payload: "hi".into(),
    };
    let line = serde_json::to_string(&entry).expect("serialize");
    assert!(
        line.contains(r#""origin":"step""#),
        "step origin should be the literal \"step\": {line}"
    );
}

#[test]
fn origin_target_omitted_when_none() {
    let entry = LogEntry {
        ts: "2026-04-23T12:00:00.000Z".into(),
        origin: Origin::Step,
        target: None,
        payload: "hi".into(),
    };
    let line = serde_json::to_string(&entry).expect("serialize");
    assert!(
        !line.contains("\"target\""),
        "target=None must be omitted: {line}"
    );
}

#[test]
fn origin_target_present_when_some() {
    let entry = LogEntry {
        ts: "2026-04-23T12:00:00.000Z".into(),
        origin: Origin::Step,
        target: Some(mk_plugin("nefor-tui")),
        payload: "hi".into(),
    };
    let line = serde_json::to_string(&entry).expect("serialize");
    assert!(
        line.contains(r#""target":"nefor-tui""#),
        "target=Some must serialize: {line}"
    );
}

#[test]
fn plugin_name_reserves_step() {
    assert!(PluginName::new("step").is_err());
}
