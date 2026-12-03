//! One-time, connection-scoped startup exchange. Neither frame is a log row.
use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde_json::{Map, Value};

pub(crate) const BOOT_READY: &str = "engine.executor.boot_ready";
pub(crate) const BOOT_ACCEPTED: &str = "engine.executor.boot_accepted";

fn body(kind: &str) -> Map<String, Value> {
    Map::from_iter([("kind".into(), kind.into())])
}

fn matches(body: Body, kind: &str) -> bool {
    matches!(body, Body::Event(b) if b.len() == 1 && b.get("kind").and_then(Value::as_str) == Some(kind))
}

pub(crate) fn ready_line() -> String {
    PluginOutgoing::event(body(BOOT_READY)).to_line()
}

pub(super) fn is_ready(line: &str) -> bool {
    PluginOutgoing::parse_line(line).is_ok_and(|msg| matches(msg.body, BOOT_READY))
}

pub(super) fn accepted_line() -> String {
    Envelope::event(PluginName::engine(), Timestamp::now(), body(BOOT_ACCEPTED)).to_line()
}

pub(super) fn is_accepted(line: &str) -> bool {
    Envelope::parse_line(line)
        .is_ok_and(|msg| msg.from == PluginName::engine() && matches(msg.body, BOOT_ACCEPTED))
}
