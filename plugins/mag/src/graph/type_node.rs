//! Structural checks over the type schemes in factory declarations.
//!
//! A scheme is a semantic descriptor that may contain `{kind = "variable"}`
//! nodes. These checks are the registry's: they decide whether a declaration
//! is well formed and whether a compiled actor specializes its factory. Type
//! compatibility between concrete descriptors is the compiler's business
//! (`super::semantic`).

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::plain::{dense, is_table};

const PRIMITIVES: &[&str] = &["JsonValue", "Unit", "Bool", "Int", "Float", "String"];

fn allowed_keys(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "primitive" | "variable" => &["kind", "name"],
        "named" => &["kind", "name", "arguments", "body"],
        "adt" => &["kind", "name", "arguments", "constructors"],
        "list" | "set" => &["kind", "item"],
        "map" => &["kind", "key", "value"],
        "record" => &["kind", "fields"],
        "product" => &["kind", "items"],
        _ => return None,
    })
}

/// Whether `node` is a table whose keys are exactly `allowed`, apart from the
/// `optional` ones, which may be absent.
fn exact_keys(node: &Value, allowed: &[&str], optional: &[&str]) -> bool {
    let fields = match node {
        Value::Object(fields) => fields,
        Value::Array(items) if items.is_empty() => {
            return allowed.iter().all(|key| optional.contains(key));
        }
        _ => return false,
    };
    fields.keys().all(|key| allowed.contains(&key.as_str()))
        && allowed
            .iter()
            .all(|key| fields.contains_key(*key) || optional.contains(key))
}

fn name(node: &Value) -> Option<&str> {
    node.get("name").and_then(Value::as_str)
}

fn list<'a>(node: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    node.get(key).and_then(Value::as_array)
}

/// Checks that `node` is a well-formed scheme. `variables` lists the names a
/// `variable` node may use; `None` admits no variables at all.
pub(crate) fn validate(node: &Value, variables: Option<&[&str]>) -> Result<(), String> {
    let variables = variables.map(|names| names.iter().copied().collect::<HashSet<_>>());
    validate_at(node, variables.as_ref(), "type")
}

fn validate_at(node: &Value, variables: Option<&HashSet<&str>>, path: &str) -> Result<(), String> {
    let kind = node.get("kind").and_then(Value::as_str);
    let Some((kind, allowed)) = kind.and_then(|kind| allowed_keys(kind).map(|keys| (kind, keys)))
    else {
        return Err(format!("{path} has an illegal or missing kind"));
    };
    let optional: &[&str] = if kind == "named" { &["body"] } else { &[] };
    if !exact_keys(node, allowed, optional) {
        return Err(format!("{path} has missing or unknown fields"));
    }
    match kind {
        "primitive" => {
            if !name(node).is_some_and(|name| PRIMITIVES.contains(&name)) {
                return Err(format!("{path} has an illegal primitive"));
            }
        }
        "variable" => {
            let resolved = name(node)
                .zip(variables)
                .is_some_and(|(name, variables)| variables.contains(name));
            if !resolved {
                return Err(format!("{path} has an unresolved variable"));
            }
        }
        "named" | "adt" => {
            if !name(node).is_some_and(|name| !name.is_empty() && name.contains('.')) {
                return Err(format!("{path} nominal name must be qualified"));
            }
            let arguments = node.get("arguments").unwrap_or(&Value::Null);
            if !dense(arguments) {
                return Err(format!("{path}.arguments must be a dense list"));
            }
            for (index, argument) in list(node, "arguments").into_iter().flatten().enumerate() {
                validate_at(
                    argument,
                    variables,
                    &format!("{path}.arguments[{}]", index + 1),
                )?;
            }
            if kind == "named" {
                if let Some(body) = node.get("body") {
                    validate_at(body, variables, &format!("{path}.body"))?;
                }
            } else {
                let constructors = list(node, "constructors").filter(|items| !items.is_empty());
                let Some(constructors) = constructors else {
                    return Err(format!(
                        "{path}.constructors must be a non-empty dense list"
                    ));
                };
                let mut previous: Option<&str> = None;
                for (index, constructor) in constructors.iter().enumerate() {
                    let current = name(constructor).filter(|name| !name.is_empty());
                    let sorted = current
                        .is_some_and(|current| previous.is_none_or(|previous| current > previous));
                    if !exact_keys(constructor, &["name", "payload"], &[]) || !sorted {
                        return Err(format!(
                            "{path}.constructors must have unique sorted {{name,payload}} entries"
                        ));
                    }
                    previous = current;
                    validate_at(
                        &constructor["payload"],
                        variables,
                        &format!("{path}.constructors[{}].payload", index + 1),
                    )?;
                }
            }
        }
        "list" | "set" => validate_at(&node["item"], variables, &format!("{path}.item"))?,
        "map" => {
            validate_at(&node["key"], variables, &format!("{path}.key"))?;
            validate_at(&node["value"], variables, &format!("{path}.value"))?;
        }
        "record" => {
            if !dense(&node["fields"]) {
                return Err(format!("{path}.fields must be a dense list"));
            }
            let mut previous: Option<&str> = None;
            for (index, field) in list(node, "fields").into_iter().flatten().enumerate() {
                let current = name(field).filter(|name| !name.is_empty());
                let sorted = current
                    .is_some_and(|current| previous.is_none_or(|previous| current > previous));
                if !exact_keys(field, &["name", "type"], &[]) || !sorted {
                    return Err(format!(
                        "{path}.fields must have unique, sorted {{name,type}} entries"
                    ));
                }
                previous = current;
                validate_at(
                    &field["type"],
                    variables,
                    &format!("{path}.fields[{}].type", index + 1),
                )?;
            }
        }
        _ => {
            let items = list(node, "items").filter(|items| items.len() >= 2);
            let Some(items) = items else {
                return Err(format!("{path}.items needs at least two types"));
            };
            for (index, item) in items.iter().enumerate() {
                validate_at(item, variables, &format!("{path}.items[{}]", index + 1))?;
            }
        }
    }
    Ok(())
}

/// Structural equality, except that two nominal types (`named` or `adt`) are
/// equal when their names and arguments are: a nominal body is not compared.
pub(crate) fn equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return left.is_none() && right.is_none();
    };
    if !is_table(left) || !is_table(right) {
        return !is_table(left) && !is_table(right) && left == right;
    }
    fn nominal(value: &Value) -> Option<&str> {
        value
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| *kind == "named" || *kind == "adt")
    }
    if let (Some(a), Some(b)) = (nominal(left), nominal(right)) {
        if a == b {
            return left.get("name") == right.get("name")
                && equal(left.get("arguments"), right.get("arguments"));
        }
    }
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| equal(Some(x), Some(y)))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, x)| equal(Some(x), b.get(key)))
        }
        (Value::Array(a), Value::Object(b)) | (Value::Object(b), Value::Array(a)) => {
            a.is_empty() && b.is_empty()
        }
        _ => false,
    }
}

/// Replaces every variable in `node` by its binding. An unbound variable
/// substitutes to nothing.
pub(crate) fn substitute(node: &Value, bindings: &Map<String, Value>) -> Option<Value> {
    let kind = node.get("kind").and_then(Value::as_str);
    if kind == Some("variable") {
        return name(node).and_then(|name| bindings.get(name)).cloned();
    }
    let Value::Object(fields) = node else {
        return Some(node.clone());
    };
    let mut copy = Map::new();
    for (key, value) in fields {
        if !is_table(value) {
            copy.insert(key.clone(), value.clone());
            continue;
        }
        let has_kind = value
            .get("kind")
            .is_some_and(|kind| !kind.is_null() && kind != &Value::Bool(false));
        if has_kind {
            if let Some(substituted) = substitute(value, bindings) {
                copy.insert(key.clone(), substituted);
            }
            continue;
        }
        let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
        let substituted = items
            .iter()
            .map(|item| {
                let field = |inner: &str| {
                    let mut entry = Map::new();
                    if let Some(name) = item.get("name") {
                        entry.insert("name".into(), name.clone());
                    }
                    if let Some(inner_value) = item.get(inner).and_then(|v| substitute(v, bindings))
                    {
                        entry.insert(inner.into(), inner_value);
                    }
                    Value::Object(entry)
                };
                match (kind, key.as_str()) {
                    (Some("record"), "fields") => field("type"),
                    (Some("adt"), "constructors") => field("payload"),
                    _ => substitute(item, bindings).unwrap_or(Value::Null),
                }
            })
            .collect::<Vec<_>>();
        copy.insert(
            key.clone(),
            if substituted.is_empty() {
                Value::Object(Map::new())
            } else {
                Value::Array(substituted)
            },
        );
    }
    Some(Value::Object(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_rejects_unqualified_names_and_unsorted_fields() {
        assert!(validate(&json!({"kind": "primitive", "name": "String"}), None).is_ok());
        assert_eq!(
            validate(
                &json!({"kind": "named", "name": "Task", "arguments": []}),
                None
            ),
            Err("type nominal name must be qualified".into())
        );
        assert_eq!(
            validate(
                &json!({"kind": "record", "fields": [
                    {"name": "b", "type": {"kind": "primitive", "name": "Int"}},
                    {"name": "a", "type": {"kind": "primitive", "name": "Int"}}]}),
                None
            ),
            Err("type.fields must have unique, sorted {name,type} entries".into())
        );
        assert_eq!(
            validate(&json!({"kind": "variable", "name": "T"}), None),
            Err("type has an unresolved variable".into())
        );
        assert!(validate(&json!({"kind": "variable", "name": "T"}), Some(&["T"])).is_ok());
        assert_eq!(
            validate(
                &json!({"kind": "list", "item": {"kind": "constructor"}}),
                None
            ),
            Err("type.item has an illegal or missing kind".into())
        );
    }

    #[test]
    fn nominal_equality_ignores_bodies() {
        let with_body = json!({"kind": "named", "name": "a.B", "arguments": [], "body": {"kind": "record", "fields": []}});
        let without = json!({"kind": "named", "name": "a.B", "arguments": []});
        assert!(equal(Some(&with_body), Some(&without)));
        assert!(!equal(
            Some(&without),
            Some(&json!({"kind": "named", "name": "a.C", "arguments": []}))
        ));
    }

    #[test]
    fn substitute_replaces_variables_in_records_and_lists() {
        let scheme = json!({"kind": "record", "fields": [
            {"name": "items", "type": {"kind": "list", "item": {"kind": "variable", "name": "T"}}}]});
        let bindings = json!({"T": {"kind": "primitive", "name": "Int"}});
        assert_eq!(
            substitute(&scheme, bindings.as_object().unwrap()),
            Some(json!({"kind": "record", "fields": [
                {"name": "items", "type": {"kind": "list", "item": {"kind": "primitive", "name": "Int"}}}]}))
        );
    }
}
