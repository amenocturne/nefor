//! Plain-data helpers shared by the graph modules.
//!
//! Artifacts and deltas arrive as JSON, but the contracts and checks were
//! written against Lua tables, where an empty list and an empty object are the
//! same value. These helpers keep that equivalence so the Rust checks accept
//! and reject exactly what the Lua kernel does.

use serde_json::Value;

/// Whether `value` is a dense list. An empty object counts, because a Lua
/// empty table is both.
pub(crate) fn dense(value: &Value) -> bool {
    match value {
        Value::Array(_) => true,
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// The items of a list, or none for anything else (Lua's `ipairs(x or {})`).
pub(crate) fn items(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

/// A non-empty string, or `None`.
pub(crate) fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// Structural equality where an empty list equals an empty object.
pub(crate) fn plain_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| plain_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| plain_equal(x, y)))
        }
        (Value::Array(a), Value::Object(b)) | (Value::Object(b), Value::Array(a)) => {
            a.is_empty() && b.is_empty()
        }
        _ => left == right,
    }
}

/// Whether a Lua `type(value) == "table"` check would pass.
pub(crate) fn is_table(value: &Value) -> bool {
    matches!(value, Value::Array(_) | Value::Object(_))
}

/// A JSON number that is an integer, as Lua's `value % 1 == 0` sees it.
pub(crate) fn as_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|float| float.fract() == 0.0 && float.is_finite())
                .map(|float| float as i64)
        }),
        _ => None,
    }
}

/// Lua's `string.format("%q", text)`: a double-quoted string with Lua escapes.
pub(crate) fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\\n"),
            '\r' => quoted.push_str("\\r"),
            c if c.is_ascii_control() => {
                if chars.peek().is_some_and(char::is_ascii_digit) {
                    quoted.push_str(&format!("\\{:03}", c as u32));
                } else {
                    quoted.push_str(&format!("\\{}", c as u32));
                }
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Lua's `tostring` for the scalar values error messages interpolate.
pub(crate) fn lua_tostring(value: Option<&Value>) -> String {
    match value {
        None => "nil".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 => format!("{float:.1}"),
            _ => number.to_string(),
        },
        Some(other) => other.to_string(),
    }
}
