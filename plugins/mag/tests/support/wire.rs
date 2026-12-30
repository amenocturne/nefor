//! MAG, the tool-gate and the providers read `{"from": <sender>, "body":
//! <message>}` lines and write each message body as its own line, after a
//! first `{"ready":true}` line.
use serde_json::{Map, Value};

#[path = "input.rs"]
mod input;
pub(crate) use input::line;

/// The message body of an output line, or `None` for the
/// `{"ready":true}` line.
pub(crate) fn message_body(line: &str) -> Option<Map<String, Value>> {
    let Value::Object(line) = serde_json::from_str(line).expect("parse output line") else {
        panic!("output line is not an object");
    };
    (line.get("ready") != Some(&Value::Bool(true))).then_some(line)
}
