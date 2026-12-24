use mlua::{Lua, Value};
use nefor_lua_executor::{
    event_log::{LogEntry, Origin},
    lua::log::log_entry_to_lua_table_with,
    newtypes::PluginName,
};

fn lua() -> Lua {
    Lua::new()
}

const TS: &str = "2026-04-23T12:34:56.000Z";

#[test]
fn log_entry_to_lua_table_origin_and_target() {
    let l = lua();
    let entry = LogEntry {
        ts: TS.into(),
        origin: Origin::Plugin(PluginName::new("mock-plugin").unwrap()),
        target: Some(PluginName::new("nefor-tui").unwrap()),
        payload: "hello body".into(),
    };
    let tbl = log_entry_to_lua_table_with(&l, &entry, l.create_string(&entry.payload).unwrap())
        .expect("convert ok");
    let ts_s: String = tbl.get("ts").unwrap();
    let origin: String = tbl.get("origin").unwrap();
    let target: String = tbl.get("target").unwrap();
    let payload: String = tbl.get("payload").unwrap();
    assert_eq!(ts_s, "2026-04-23T12:34:56.000Z");
    assert_eq!(origin, "mock-plugin");
    assert_eq!(target, "nefor-tui");
    assert_eq!(payload, "hello body");
}

#[test]
fn log_entry_step_origin_serializes_as_step() {
    let l = lua();
    let entry = LogEntry {
        ts: TS.into(),
        origin: Origin::Step,
        target: None,
        payload: "p".into(),
    };
    let tbl = log_entry_to_lua_table_with(&l, &entry, l.create_string(&entry.payload).unwrap())
        .expect("convert ok");
    let origin: String = tbl.get("origin").unwrap();
    assert_eq!(origin, "step");
    let target_val: Value = tbl.get("target").unwrap();
    assert!(matches!(target_val, Value::Nil));
}
