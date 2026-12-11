//! Which image references a run result holds.

use serde_json::{json, Map, Value};

fn is_image_reference(value: &Map<String, Value>) -> bool {
    value.get("type").and_then(Value::as_str) == Some("media")
        && value
            .get("media_type")
            .and_then(Value::as_str)
            .is_some_and(|media| media.starts_with("image/"))
        && !value.contains_key("data")
        && value
            .get("occurrence")
            .and_then(Value::as_str)
            .is_some_and(|occurrence| !occurrence.is_empty())
}

fn walk(
    value: &Value,
    path: &mut Vec<Value>,
    bindings: &Map<String, Value>,
    refs: &mut Vec<Value>,
) {
    match value {
        Value::Object(fields) if is_image_reference(fields) => {
            let occurrence = fields.get("occurrence").cloned().unwrap_or(Value::Null);
            if let Some(binding) = occurrence
                .as_str()
                .and_then(|occurrence| bindings.get(occurrence))
            {
                let mut reference = Map::new();
                reference.insert("path".into(), Value::Array(path.clone()));
                reference.insert("occurrence".into(), occurrence.clone());
                for field in ["capability_id", "tool_call_id"] {
                    if let Some(value) = binding.get(field) {
                        reference.insert(field.into(), value.clone());
                    }
                }
                refs.push(Value::Object(reference));
            }
        }
        Value::Object(fields) => {
            // Keys in sorted order, so the references come out in a stable
            // order.
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort();
            for key in keys {
                path.push(json!(key));
                walk(&fields[key], path, bindings, refs);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(json!(index + 1));
                walk(child, path, bindings, refs);
                path.pop();
            }
        }
        _ => {}
    }
}

/// The image references in a run result that are bound to provider calls,
/// each with its path inside the result (1-based list indices), or `None`.
pub(crate) fn image_references(result: &Value, bindings: &Value) -> Option<Value> {
    let bindings = bindings
        .as_object()
        .filter(|bindings| !bindings.is_empty())?;
    let mut refs = Vec::new();
    walk(result, &mut Vec::new(), bindings, &mut refs);
    (!refs.is_empty()).then_some(Value::Array(refs))
}
