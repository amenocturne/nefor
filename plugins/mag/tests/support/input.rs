use serde_json::{json, Map, Value};

/// One input line for a JSON-lines plugin.
pub(crate) fn line(from: &str, body: Map<String, Value>) -> String {
    json!({"from": from, "body": body}).to_string()
}
