use nefor_lua_executor::newtypes::{PluginName, PluginNameError, Timestamp};

#[test]
fn plugin_name_rejects_empty() {
    assert_eq!(PluginName::new(""), Err(PluginNameError::Empty));
}

#[test]
fn plugin_name_rejects_engine() {
    assert_eq!(
        PluginName::new("engine"),
        Err(PluginNameError::Reserved("engine".into()))
    );
}

#[test]
fn plugin_name_rejects_step() {
    assert_eq!(
        PluginName::new("step"),
        Err(PluginNameError::Reserved("step".into()))
    );
}

#[test]
fn plugin_name_accepts_normal() {
    let n = PluginName::new("mock-plugin").expect("valid");
    assert_eq!(n.as_str(), "mock-plugin");
}

#[test]
fn plugin_name_deserialize_accepts_engine() {
    let n: PluginName = serde_json::from_str(r#""engine""#).expect("engine is valid on the wire");
    assert_eq!(n.as_str(), "engine");
}

#[test]
fn plugin_name_deserialize_rejects_empty() {
    let err = serde_json::from_str::<PluginName>(r#""""#).unwrap_err();
    assert!(err.to_string().contains("empty"));
}

#[test]
fn timestamp_truncates_submillisecond() {
    let t = Timestamp::from_offset(time::macros::datetime!(2026-04-21 12:34:56.789123456 UTC));
    assert_eq!(t.to_iso8601(), "2026-04-21T12:34:56.789Z");
}
