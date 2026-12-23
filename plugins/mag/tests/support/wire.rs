//! MAG, the tool-gate and the providers read `{"from": <sender>, "body":
//! <message>}` lines and write each message body as its own line, after a
//! first `{"ready":true}` line.
use serde_json::{json, Map, Value};

/// One input line for a JSON-lines plugin.
pub(crate) fn line(from: &str, body: Map<String, Value>) -> String {
    json!({"from": from, "body": body}).to_string()
}

/// The message body of an output line, or `None` for the
/// `{"ready":true}` line.
pub(crate) fn message_body(line: &str) -> Option<Map<String, Value>> {
    let Value::Object(line) = serde_json::from_str(line).expect("parse output line") else {
        panic!("output line is not an object");
    };
    (line.get("ready") != Some(&Value::Bool(true))).then_some(line)
}
