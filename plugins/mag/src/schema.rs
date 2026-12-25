//! What JSON a MAG type is, for a node that asks a model for a value of it.

use mag::schema::{TypeSchema, SCHEMA_VERSION};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// The answer to `mag.schema`: the type's JSON Schema or, when the request has a
/// draft in `source`, what is wrong with that.
pub(crate) fn answer(request: &Map<String, Value>) -> Value {
    let id = request.get("id");
    let answer =
        |field: &str, value: Value| json!({"kind": "mag.schema_result", "id": id, field: value});
    let schema = match read_schema(request.get("schema")) {
        Ok(schema) => schema,
        Err(error) => return answer("error", json!(error)),
    };
    match request.get("source") {
        None => answer("json_schema", schema.to_json_schema()),
        Some(Value::String(draft)) => answer("validation", check_draft(&schema, draft)),
        Some(_) => answer("error", json!("expected draft text")),
    }
}

fn read_schema(schema: Option<&Value>) -> Result<TypeSchema, String> {
    let schema = TypeSchema::deserialize(schema.unwrap_or(&Value::Null))
        .map_err(|error| format!("invalid MAG type schema: {error}"))?;
    if schema.version != SCHEMA_VERSION {
        return Err(format!("unsupported MAG schema version {}", schema.version));
    }
    Ok(schema)
}

fn check_draft(schema: &TypeSchema, draft: &str) -> Value {
    match serde_json::from_str(draft) {
        Ok(value) => json!(schema.validate_value(value)),
        Err(error) => json!({"ok": false, "error": describe(&error, draft)}),
    }
}

/// Where the draft stops being JSON, with the text around that place.
fn describe(error: &serde_json::Error, draft: &str) -> Value {
    const BEFORE: usize = 81;
    const LONGEST: usize = 240;
    let line = draft.lines().nth(error.line().saturating_sub(1));
    let line = line.unwrap_or_default();
    let mut start = error.column().saturating_sub(BEFORE).min(line.len());
    while !line.is_char_boundary(start) {
        start += 1;
    }
    let excerpt: String = line[start..].chars().take(LONGEST).collect();
    json!({
        "kind": "invalid_json",
        "code": "invalid_json",
        "message": error.to_string(),
        "line": error.line(),
        "column": error.column(),
        "excerpt": excerpt,
        "excerpt_start_column": start + 1,
    })
}
