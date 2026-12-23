//! The bodies more than one part of the gate reads or writes.

use serde_json::{json, Value};

/// A string field, or `None` when it is absent or something else.
pub(crate) fn text<'a>(body: &'a Value, field: &str) -> Option<&'a str> {
    body.get(field).and_then(Value::as_str)
}

/// The answer to a caller whose tool did not run.
pub(crate) fn tool_error(id: &str, message: &str) -> Value {
    json!({ "kind": "tool.result", "id": id, "error": message })
}
