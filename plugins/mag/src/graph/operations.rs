//! Declarative program operations: their preflight against the initial
//! program, and materializing one into a delta when its trigger fires.
//!
//! An operation waits on one output of the initial program. Each time that
//! output produces a value, the operation evaluates its flat expression list
//! over the value and its captures, and instantiates its template: fresh
//! actor ids, bound scalar params, relocated actor references, routes,
//! messages and logical nodes.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::plain::{as_integer, dense, is_table, items, lua_tostring, plain_equal, text};
use super::registry::Registry;
use super::semantic;

/// The topology check a template must pass. Preflight builds the initial
/// program plus the template's actors and routes under placeholder ids and
/// asks topology whether its routes, transforms and input coverage hold, with
/// the same rules a static apply uses.
pub(crate) trait TemplateTopology {
    fn preflight(&self, modification: &Value) -> Result<(), String>;
}

/// The id of a materialized route: the JSON text of its two ports.
pub(crate) fn edge_id(from: &Value, to: &Value) -> String {
    let mut ports = json!({"from": from, "to": to});
    ports.sort_all_objects();
    ports.to_string()
}

fn type_id(descriptor: Option<&Value>) -> Option<String> {
    descriptor.and_then(|descriptor| semantic::id(descriptor).ok())
}

fn string_type_id() -> Option<String> {
    type_id(Some(&json!({"kind": "primitive", "name": "String"})))
}

fn primitive_named(descriptor: Option<&Value>, name: &str) -> bool {
    descriptor.is_some_and(|descriptor| {
        descriptor.get("kind").and_then(Value::as_str) == Some("primitive")
            && descriptor.get("name").and_then(Value::as_str) == Some(name)
    })
}

fn exact(value: Option<&Value>, fields: &[&str], label: &str) -> Result<(), String> {
    let Some(object) = value.filter(|value| is_table(value)) else {
        return Err(format!("{label} must be an object"));
    };
    if let Value::Object(object) = object {
        if let Some(key) = object.keys().find(|key| !fields.contains(&key.as_str())) {
            return Err(format!("{label} has unknown field {key}"));
        }
    } else if let Some(Value::Array(list)) = value {
        if !list.is_empty() {
            return Err(format!("{label} has unknown field 1"));
        }
    }
    if let Some(field) = fields.iter().find(|field| object.get(**field).is_none()) {
        return Err(format!("{label} requires {field}"));
    }
    Ok(())
}

fn validate_typed(
    descriptor: Option<&Value>,
    id: Option<&Value>,
    label: &str,
) -> Result<(), String> {
    let id = text(id);
    if id.is_none() || type_id(descriptor).as_deref() != id {
        return Err(format!(
            "{label} semantic descriptor identity is absent or mismatched"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Local,
    Existing,
}

/// The actor an endpoint reference names: a template slot or an actor of the
/// initial program.
fn endpoint(reference: Option<&Value>) -> Option<(Scope, Option<&Value>)> {
    let reference = reference?;
    let value = reference.get("value").filter(|value| is_table(value))?;
    match reference.get("constructor").and_then(Value::as_str) {
        Some("LocalActorRef") => Some((Scope::Local, value.get("slot"))),
        Some("ExistingActorRef") => Some((Scope::Existing, value.get("id"))),
        _ => None,
    }
}

fn slot_key(name: Option<&Value>) -> String {
    format!("actor:{}", lua_tostring(name))
}

/// A template port with its endpoint resolved to a concrete actor id: a
/// slot's id when `ids` binds it, otherwise the reference's own name.
fn port_value(port: &Value, ids: &HashMap<String, Value>) -> Value {
    let (scope, name) = endpoint(port.get("endpoint")).unwrap_or((Scope::Existing, None));
    let id = match scope {
        Scope::Local => ids.get(&slot_key(name)).or(name),
        Scope::Existing => name,
    };
    let mut value = Map::new();
    value.insert(
        "endpoint".into(),
        json!({"constructor": "ActorEndpoint", "value": match id {
            Some(id) => json!({"id": id}),
            None => json!({}),
        }}),
    );
    for key in ["type", "type_id", "wire"] {
        if let Some(field) = port.get(key) {
            value.insert(key.into(), field.clone());
        }
    }
    Value::Object(value)
}

fn path_value<'a>(root: &'a Value, path: Option<&Value>) -> Option<&'a Value> {
    let path = path.filter(|path| dense(path))?;
    let parts = items(Some(path));
    if parts.is_empty() {
        return None;
    }
    let mut value = root;
    for part in parts {
        let key = text(Some(part))?;
        value = value.as_object()?.get(key)?;
    }
    Some(value)
}

fn overlapping(left: Option<&Value>, right: Option<&Value>) -> bool {
    let (left, right) = (items(left), items(right));
    left.iter().zip(right).all(|(a, b)| lua_equal(a, b))
}

/// Lua's `==` on plain values: numbers compare by value, tables never equal
/// unless they are the same table.
fn lua_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => false,
        _ => left == right,
    }
}

fn get_mut_path<'a>(root: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    let mut current = root;
    for part in path {
        current = current.as_object_mut()?.get_mut(part.as_str()?)?;
    }
    Some(current)
}

fn set_path(root: &mut Value, path: &[Value], value: Option<Value>) -> Result<(), String> {
    let Some((last, parents)) = path.split_last() else {
        return Err("parameter path is absent".into());
    };
    let parent = get_mut_path(root, parents)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "parameter path is absent".to_owned())?;
    let key = lua_tostring(Some(last));
    match value {
        Some(value) => {
            parent.insert(key, value);
        }
        None => {
            parent.remove(&key);
        }
    }
    Ok(())
}

/// The initial program's actor outputs, keyed by endpoint and wire.
fn initial_outputs(initial: &Value) -> Vec<(&Value, &Value)> {
    let mut outputs = Vec::new();
    for actor in items(initial.get("actors")) {
        for port in items(actor.get("outputs")) {
            outputs.push((port, actor));
        }
    }
    outputs
}

/// A relocation's `path` and `shape`, which identify it.
type RelocationKey = (Option<Value>, Option<Value>);

fn same_endpoint(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => plain_equal(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Checks every operation against the initial program and the registry and
/// returns them normalized: a template path that starts at the trigger is
/// rewritten to start at the trigger actor's logical owner.
pub(crate) fn preflight(
    initial: &Value,
    operations: &Value,
    registry: &Registry,
    topology: &dyn TemplateTopology,
) -> Result<Vec<Value>, String> {
    if !dense(operations) {
        return Err("program.operations must be a dense list".into());
    }
    let program = Program {
        initial,
        outputs: initial_outputs(initial),
        registry,
        topology,
    };
    let mut ids = HashSet::new();
    let mut checked = Vec::new();
    for (index, operation) in items(Some(operations)).iter().enumerate() {
        let label = format!("program.operations[{}]", index + 1);
        checked.push(preflight_operation(&program, operation, &label, &mut ids)?);
    }
    Ok(checked)
}

/// What every operation of one program is checked against.
struct Program<'a> {
    initial: &'a Value,
    outputs: Vec<(&'a Value, &'a Value)>,
    registry: &'a Registry,
    topology: &'a dyn TemplateTopology,
}

fn preflight_operation(
    program: &Program<'_>,
    operation: &Value,
    label: &str,
    ids: &mut HashSet<String>,
) -> Result<Value, String> {
    let Program {
        initial,
        outputs,
        registry,
        topology,
    } = program;
    let (initial, registry, topology) = (*initial, *registry, *topology);
    exact(
        Some(operation),
        &["id", "on", "captures", "expressions", "template"],
        label,
    )?;
    let Some(id) = text(operation.get("id")).filter(|id| !ids.contains(*id)) else {
        return Err(format!("{label} id is absent or duplicate"));
    };
    ids.insert(id.to_owned());
    let on = &operation["on"];
    exact(
        Some(on),
        &["endpoint", "type", "type_id", "wire"],
        &format!("{label}.on"),
    )?;
    let source = outputs.iter().find(|(port, _)| {
        same_endpoint(port.get("endpoint"), on.get("endpoint"))
            && lua_tostring(port.get("wire")) == lua_tostring(on.get("wire"))
    });
    if !source.is_some_and(|(port, _)| port.get("type_id") == on.get("type_id")) {
        return Err(format!("{label} trigger is not an initial endpoint output"));
    }
    validate_typed(on.get("type"), on.get("type_id"), &format!("{label}.on"))?;
    let boundary = initial.pointer("/result/from");
    for leaf in items(boundary.and_then(|boundary| boundary.get("leaves"))) {
        let port = leaf.get("port");
        let wire = port.and_then(|port| port.get("wire"));
        if wire == on.get("wire")
            && same_endpoint(
                port.and_then(|port| port.get("endpoint")),
                on.get("endpoint"),
            )
        {
            return Err(format!("{label} may not bind the result boundary"));
        }
    }
    let captures = &operation["captures"];
    let expressions = &operation["expressions"];
    if !is_table(captures) || !dense(expressions) || items(Some(expressions)).is_empty() {
        return Err(format!("{label} captures/expressions are malformed"));
    }
    if let Value::Array(list) = captures {
        if !list.is_empty() {
            return Err(format!("{label} has malformed capture"));
        }
    }
    for (capture_id, capture) in captures.as_object().into_iter().flatten() {
        if capture_id.is_empty() || !is_table(capture) {
            return Err(format!("{label} has malformed capture"));
        }
        validate_typed(
            capture.get("semantic_type"),
            capture.get("semantic_type_id"),
            &format!("{label}.captures.{capture_id}"),
        )?;
        let violation = semantic::violation(
            capture.get("semantic_type").unwrap_or(&Value::Null),
            capture.get("value").unwrap_or(&Value::Null),
        )
        .map_err(|error| format!("malformed program operation: {error}"))?;
        if violation.is_some() {
            return Err(format!("{label} capture value is malformed"));
        }
    }

    let mut expression_types: HashMap<String, Value> = HashMap::new();
    for (expression_index, envelope) in items(Some(expressions)).iter().enumerate() {
        if !is_table(envelope) {
            return Err(format!("{label} malformed expression envelope"));
        }
        let expression = envelope.get("value");
        let constructor = envelope.get("constructor").and_then(Value::as_str);
        let fields: &[&str] = match constructor {
            Some("Trigger") => &["id", "result_type"],
            Some("Capture") => &["id", "result_type", "capture"],
            Some("Field") => &["id", "result_type", "record", "field"],
            Some("IntToDecimalString") => &["id", "result_type", "value"],
            Some("ConcatStrings") => &["id", "result_type", "values"],
            _ => return Err(format!("{label} unknown expression constructor")),
        };
        exact(expression, fields, &format!("{label} expression"))?;
        let expression = expression.unwrap_or(&Value::Null);
        let expression_id = text(expression.get("id"));
        let malformed = expression_id.is_none_or(|id| expression_types.contains_key(id))
            || text(expression.get("result_type")).is_none();
        let (false, Some(expression_id)) = (malformed, expression_id) else {
            return Err(format!("{label} has malformed expression"));
        };
        let lookup = |key: Option<&Value>| {
            key.and_then(Value::as_str)
                .and_then(|key| expression_types.get(key))
        };
        let descriptor = match constructor {
            Some("Trigger") => on.get("type").cloned(),
            Some("Capture") => expression
                .get("capture")
                .and_then(Value::as_str)
                .and_then(|capture| captures.get(capture))
                .and_then(|capture| capture.get("semantic_type"))
                .cloned(),
            Some("Field") => {
                let record = lookup(expression.get("record"));
                let body = record.map(|record| {
                    let named = record.get("kind").and_then(Value::as_str) == Some("named");
                    match record.get("body") {
                        Some(body) if named => body,
                        _ => record,
                    }
                });
                items(body.and_then(|body| body.get("fields")))
                    .iter()
                    .find(|field| field.get("name") == expression.get("field"))
                    .and_then(|field| field.get("type"))
                    .cloned()
            }
            Some("IntToDecimalString") => {
                if !primitive_named(lookup(expression.get("value")), "Int") {
                    return Err(format!(
                        "{label} decimal conversion requires an earlier Int expression"
                    ));
                }
                Some(json!({"kind": "primitive", "name": "String"}))
            }
            _ => {
                let values = expression.get("values");
                if !values.is_some_and(dense) {
                    return Err(format!("{label} concatenation requires an expression list"));
                }
                for value in items(values) {
                    if !primitive_named(lookup(Some(value)), "String") {
                        return Err(format!(
                            "{label} concatenation requires earlier String expressions"
                        ));
                    }
                }
                Some(json!({"kind": "primitive", "name": "String"}))
            }
        };
        let result_type = expression.get("result_type").and_then(Value::as_str);
        let Some(descriptor) = descriptor.filter(|d| type_id(Some(d)).as_deref() == result_type)
        else {
            return Err(format!(
                "{label}.expressions[{}] result semantic type is incorrect",
                expression_index + 1
            ));
        };
        expression_types.insert(expression_id.to_owned(), descriptor);
    }

    let template = &operation["template"];
    exact(
        Some(template),
        &[
            "types",
            "actors",
            "routes",
            "messages",
            "nodes",
            "actor_reference_relocations",
        ],
        &format!("{label}.template"),
    )?;
    for field in [
        "actors",
        "routes",
        "messages",
        "nodes",
        "actor_reference_relocations",
    ] {
        if !dense(&template[field]) {
            return Err(format!("{label}.template.{field} must be a dense list"));
        }
    }
    if semantic::validate_declarations(&template["types"]).is_err() {
        return Err(format!("{label}.template.types are invalid"));
    }

    let string_id = string_type_id();
    let mut slots: BTreeMap<String, &Value> = BTreeMap::new();
    let template_actors = items(template.get("actors"));
    for (actor_index, actor) in template_actors.iter().enumerate() {
        let slot_label = format!("{label}.template.actors[{}]", actor_index + 1);
        if !is_table(actor) {
            return Err(format!("{slot_label} is not an object"));
        }
        let key = text(actor.get("slot")).map(|slot| format!("actor:{slot}"));
        let Some(key) = key.filter(|key| !slots.contains_key(key)) else {
            return Err(format!("{slot_label} slot is invalid or duplicate"));
        };
        let id_type = actor
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| expression_types.get(id));
        if id_type.is_none() || type_id(id_type) != string_id {
            return Err(format!("{slot_label} id expression must produce String"));
        }
        slots.insert(key, actor);

        let factory = actor.get("factory");
        let declaration = factory
            .and_then(Value::as_str)
            .and_then(|factory| registry.declaration(factory));
        let Some(declaration) = declaration else {
            return Err(format!("unknown factory {}", lua_tostring(factory)));
        };
        let Some(factory_template) = declaration.get("template").filter(|t| is_table(t)) else {
            return Err(format!("{label} actor factory does not support templates"));
        };
        let params = actor.get("params").filter(|params| is_table(params));
        let collections = ["outputs", "parameter_bindings", "type_arguments"]
            .iter()
            .all(|key| actor.get(key).is_some_and(dense));
        let (true, Some(params)) = (collections, params) else {
            return Err(format!("{label} malformed template actor collections"));
        };
        let equals = factory_template.get("parameter_equals");
        for (key, value) in equals.and_then(Value::as_object).into_iter().flatten() {
            if !params.get(key).is_some_and(|param| lua_equal(param, value)) {
                return Err(format!(
                    "{label} factory template parameter constraint differs"
                ));
            }
        }
        let mut paths: Vec<&Value> = Vec::new();
        for binding in items(actor.get("parameter_bindings")) {
            let path = binding.get("path");
            let prior = path_value(params, path);
            let descriptor = binding
                .get("value")
                .and_then(Value::as_str)
                .and_then(|value| expression_types.get(value));
            let scalar =
                primitive_named(descriptor, "String") || primitive_named(descriptor, "Int");
            let Some(prior) = prior.filter(|_| scalar) else {
                return Err(format!("{label} invalid scalar parameter binding"));
            };
            let matches = if primitive_named(descriptor, "String") {
                prior.is_string()
            } else {
                as_integer(prior).is_some()
            };
            if !matches {
                return Err(format!("{label} scalar parameter binding type differs"));
            }
            let first = items(path).first().map(|first| lua_tostring(Some(first)));
            let overrides =
                first.is_some_and(|first| equals.and_then(|equals| equals.get(&first)).is_some());
            if overrides {
                return Err(format!("{label} binding overrides factory constraint"));
            }
            if paths.iter().any(|earlier| overlapping(Some(earlier), path)) {
                return Err(format!("{label} parameter bindings overlap"));
            }
            if let Some(path) = path {
                paths.push(path);
            }
        }
    }

    let relocation_key = |relocation: &Value| -> RelocationKey {
        (
            relocation.get("path").cloned(),
            relocation.get("shape").cloned(),
        )
    };
    let same_key = |a: &RelocationKey, b: &RelocationKey| {
        same_endpoint(a.0.as_ref(), b.0.as_ref()) && same_endpoint(a.1.as_ref(), b.1.as_ref())
    };
    let mut relocation_seen: HashMap<String, Vec<RelocationKey>> = HashMap::new();
    for relocation in items(template.get("actor_reference_relocations")) {
        let actor = relocation
            .get("actor")
            .filter(|actor| is_table(actor))
            .and_then(|actor| slots.get(&slot_key(actor.get("slot"))));
        let Some(actor) = actor else {
            return Err(format!("{label} relocation actor is absent"));
        };
        let declaration = actor
            .get("factory")
            .and_then(Value::as_str)
            .and_then(|factory| registry.declaration(factory));
        let key = relocation_key(relocation);
        let allowed = items(declaration.and_then(|d| d.pointer("/template/relocations")))
            .iter()
            .any(|candidate| same_key(&key, &relocation_key(candidate)));
        let slot = lua_tostring(actor.get("slot"));
        let seen = relocation_seen.entry(slot).or_default();
        if !allowed || seen.iter().any(|earlier| same_key(earlier, &key)) {
            return Err(format!("{label} undeclared or duplicate relocation"));
        }
        let params = actor.get("params").unwrap_or(&Value::Null);
        let Some(referenced) = path_value(params, relocation.get("path")) else {
            return Err(format!("{label} relocation path is absent"));
        };
        for binding in items(actor.get("parameter_bindings")) {
            if overlapping(binding.get("path"), relocation.get("path")) {
                return Err(format!("{label} relocation overlaps scalar binding"));
            }
        }
        let single = [referenced.clone()];
        let references: &[Value] =
            if relocation.get("shape").and_then(Value::as_str) == Some("actor_id") {
                &single
            } else if dense(referenced) {
                items(Some(referenced))
            } else {
                return Err(format!("{label} relocation references are malformed"));
            };
        for slot in references {
            if !slots.contains_key(&slot_key(Some(slot))) {
                return Err(format!("{label} relocation references unknown local actor"));
            }
        }
        seen.push(key);
    }
    for actor in template_actors {
        let declaration = actor
            .get("factory")
            .and_then(Value::as_str)
            .and_then(|factory| registry.declaration(factory));
        let params = actor.get("params").unwrap_or(&Value::Null);
        let slot = lua_tostring(actor.get("slot"));
        for relocation in items(declaration.and_then(|d| d.pointer("/template/relocations"))) {
            let present = path_value(params, relocation.get("path")).is_some();
            let optional = relocation
                .get("optional")
                .is_some_and(|optional| optional != &Value::Bool(false));
            let key = relocation_key(relocation);
            let seen = relocation_seen
                .get(&slot)
                .is_some_and(|seen| seen.iter().any(|earlier| same_key(earlier, &key)));
            if (present || !optional) && !seen {
                return Err(format!("{label} missing required factory relocation"));
            }
        }
    }

    let validate_port = |port: Option<&Value>, port_label: &str| -> Result<(), String> {
        let reference = endpoint(port.and_then(|port| port.get("endpoint")));
        let valid = match reference {
            Some((Scope::Local, name)) => slots.contains_key(&slot_key(name)),
            Some((Scope::Existing, name)) => text(name).is_some_and(|name| {
                items(initial.get("actors"))
                    .iter()
                    .any(|definition| definition.get("id").and_then(Value::as_str) == Some(name))
            }),
            None => false,
        };
        if !valid {
            return Err(format!("{port_label} has invalid endpoint reference"));
        }
        let port = port.unwrap_or(&Value::Null);
        if text(port.get("wire")).is_none() {
            return Err(format!("{port_label} wire is absent"));
        }
        validate_typed(port.get("type"), port.get("type_id"), port_label)
    };
    for actor in template_actors {
        let input = actor.get("input");
        validate_port(input, &format!("{label} actor input"))?;
        let owner = endpoint(input.and_then(|input| input.get("endpoint")));
        let owned = matches!(owner, Some((Scope::Local, name)) if name == actor.get("slot"));
        if !owned {
            return Err(format!("{label} actor input ownership differs"));
        }
        for output in items(actor.get("outputs")) {
            validate_port(Some(output), &format!("{label} actor output"))?;
        }
    }
    for route in items(template.get("routes")) {
        validate_port(route.get("from"), &format!("{label} route source"))?;
        validate_port(route.get("to"), &format!("{label} route destination"))?;
        if !route.get("transforms").is_some_and(dense) {
            return Err(format!("{label} route transforms must be a dense list"));
        }
    }
    for message in items(template.get("messages")) {
        validate_port(message.get("to"), &format!("{label} message target"))?;
        validate_typed(
            message.get("semantic_type"),
            message.get("semantic_type_id"),
            &format!("{label} message"),
        )?;
        if !message.get("transforms").is_some_and(dense) {
            return Err(format!("{label} message transforms must be a dense list"));
        }
        let Some(content) = message.get("content").filter(|content| is_table(content)) else {
            return Err(format!("{label} malformed message content"));
        };
        match content.get("constructor").and_then(Value::as_str) {
            Some("Expression") => {
                let expression = content
                    .get("value")
                    .and_then(Value::as_str)
                    .and_then(|value| expression_types.get(value));
                let expected = message.get("semantic_type_id").and_then(Value::as_str);
                if type_id(expression).as_deref() != expected {
                    return Err(format!("{label} message expression type differs"));
                }
            }
            Some("Static") => {
                let value = match content.get("value") {
                    Some(inner) if is_table(inner) => inner.get("value").cloned(),
                    Some(_) => Some(Value::Bool(false)),
                    None => None,
                };
                let violation = semantic::violation(
                    message.get("semantic_type").unwrap_or(&Value::Null),
                    &value.unwrap_or(Value::Null),
                )
                .map_err(|error| format!("malformed program operation: {error}"))?;
                if violation.is_some() {
                    return Err(format!("{label} static message value is malformed"));
                }
            }
            _ => return Err(format!("{label} unknown message content constructor")),
        }
    }

    let mut normalized = operation.clone();
    let trigger_id = on.pointer("/endpoint/value/id").cloned();
    let initial_nodes = items(initial.get("nodes"));
    if let Some(Value::Array(nodes)) = normalized.pointer_mut("/template/nodes") {
        for node in nodes {
            normalize_node(
                node,
                label,
                &slots,
                &expression_types,
                trigger_id.as_ref(),
                initial_nodes,
            )?;
        }
    }

    let mut reserved: HashSet<String> = items(initial.get("actors"))
        .iter()
        .map(|definition| lua_tostring(definition.get("id")))
        .collect();
    let mut placeholder_ids: HashMap<String, Value> = HashMap::new();
    for key in slots.keys() {
        let mut id = format!("template:{key}");
        while reserved.contains(&id) {
            id.push(':');
        }
        reserved.insert(id.clone());
        placeholder_ids.insert(key.clone(), Value::String(id));
    }
    let mut topology_actors: Vec<Value> = items(initial.get("actors")).to_vec();
    let mut local_actors = Vec::new();
    for actor in template_actors {
        let mut value = actor.clone();
        if let Value::Object(fields) = &mut value {
            if let Some(id) = placeholder_ids.get(&slot_key(actor.get("slot"))) {
                fields.insert("id".into(), id.clone());
            }
            fields.insert(
                "input".into(),
                port_value(actor.get("input").unwrap_or(&Value::Null), &placeholder_ids),
            );
            fields.insert(
                "outputs".into(),
                Value::Array(
                    items(actor.get("outputs"))
                        .iter()
                        .map(|port| port_value(port, &placeholder_ids))
                        .collect(),
                ),
            );
        }
        topology_actors.push(value.clone());
        local_actors.push(value);
    }
    // Template routes take the first route positions, replacing initial
    // routes there, exactly as the Lua kernel builds this check.
    let mut topology_routes: Vec<Value> = items(initial.get("routes")).to_vec();
    for (index, route) in items(template.get("routes")).iter().enumerate() {
        let value = json!({
            "id": format!("template-route:{}", index + 1),
            "from": port_value(route.get("from").unwrap_or(&Value::Null), &placeholder_ids),
            "to": port_value(route.get("to").unwrap_or(&Value::Null), &placeholder_ids),
            "transforms": route.get("transforms").cloned().unwrap_or(Value::Null),
        });
        match topology_routes.get_mut(index) {
            Some(slot) => *slot = value,
            None => topology_routes.push(value),
        }
    }
    let topology_modification = json!({
        "actors": topology_actors,
        "routes": topology_routes,
        "messages": [],
        "nodes": [],
        "kills": [],
        "types": template.get("types").cloned().unwrap_or(Value::Null),
    });
    topology
        .preflight(&topology_modification)
        .map_err(|error| format!("{label}: {error}"))?;
    registry
        .validate_modification(&json!({"actors": local_actors}))
        .map_err(|errors| format!("{label}: {}", errors.join("; ")))?;
    Ok(normalized)
}

fn normalize_node(
    node: &mut Value,
    label: &str,
    slots: &BTreeMap<String, &Value>,
    expression_types: &HashMap<String, Value>,
    trigger_id: Option<&Value>,
    initial_nodes: &[Value],
) -> Result<(), String> {
    let path = node.get("path");
    let members = node.get("members");
    if !path.is_some_and(dense) || items(path).is_empty() || !members.is_some_and(dense) {
        return Err(format!("{label} malformed template logical node"));
    }
    for member in items(members) {
        if !is_table(member) || !slots.contains_key(&slot_key(member.get("slot"))) {
            return Err(format!("{label} logical member is not a local actor"));
        }
    }
    for (segment_index, segment) in items(path).iter().enumerate() {
        let value = segment.get("value").filter(|value| is_table(value));
        let Some(value) = value.filter(|_| is_table(segment)) else {
            return Err(format!("{label} malformed template path segment"));
        };
        match segment.get("constructor").and_then(Value::as_str) {
            Some("FixedPathSegment") => {
                if text(value.get("value")).is_none() {
                    return Err(format!("{label} empty fixed path segment"));
                }
            }
            Some("BoundPathSegment") => {
                let descriptor = value
                    .get("value")
                    .and_then(Value::as_str)
                    .and_then(|id| expression_types.get(id));
                if !primitive_named(descriptor, "String") {
                    return Err(format!("{label} path binding requires String expression"));
                }
            }
            Some("TriggerPathSegment") if segment_index == 0 => {}
            _ => return Err(format!("{label} invalid trigger path segment")),
        }
    }
    let starts_at_trigger = items(path)
        .first()
        .and_then(|first| first.get("constructor"))
        .and_then(Value::as_str)
        == Some("TriggerPathSegment");
    if !starts_at_trigger {
        return Ok(());
    }
    let mut owner: Option<&Value> = None;
    for initial_node in initial_nodes {
        for member in items(initial_node.get("members")) {
            if Some(member) == trigger_id {
                if owner.is_some() {
                    return Err(format!("{label} trigger actor has multiple logical owners"));
                }
                owner = initial_node.get("path");
            }
        }
    }
    let Some(owner) = owner else {
        return Err(format!("{label} trigger actor has no logical owner"));
    };
    let mut prefixed: Vec<Value> = items(Some(owner))
        .iter()
        .map(|part| json!({"constructor": "FixedPathSegment", "value": {"value": part}}))
        .collect();
    prefixed.extend(items(path).iter().skip(1).cloned());
    if let Value::Object(fields) = node {
        fields.insert("path".into(), Value::Array(prefixed));
    }
    Ok(())
}

/// Instantiates a preflighted operation for one trigger value: a delta with
/// the template's actors, routes, messages and logical nodes under the ids its
/// expressions produce, and every port type declared.
pub(crate) fn materialize(operation: &Value, trigger_value: &Value) -> Result<Value, String> {
    let mut values: HashMap<String, Option<Value>> = HashMap::new();
    let value_of = |values: &HashMap<String, Option<Value>>, key: Option<&Value>| {
        key.and_then(Value::as_str)
            .and_then(|key| values.get(key).cloned().flatten())
    };
    for envelope in items(operation.get("expressions")) {
        let expression = envelope.get("value").unwrap_or(&Value::Null);
        let value = match envelope.get("constructor").and_then(Value::as_str) {
            Some("Capture") => expression
                .get("capture")
                .and_then(Value::as_str)
                .and_then(|capture| {
                    operation.pointer(&format!("/captures/{}", pointer_escape(capture)))
                })
                .and_then(|capture| capture.get("value"))
                .cloned(),
            Some("Field") => {
                let record = value_of(&values, expression.get("record"))
                    .ok_or_else(|| "field expression reads an absent record".to_owned())?;
                let field = lua_tostring(expression.get("field"));
                record.get(&field).cloned()
            }
            Some("ConcatStrings") => {
                let mut joined = String::new();
                for id in items(expression.get("values")) {
                    match value_of(&values, Some(id)) {
                        Some(Value::String(part)) => joined.push_str(&part),
                        Some(number @ Value::Number(_)) => {
                            joined.push_str(&lua_tostring(Some(&number)))
                        }
                        _ => return Err("concatenation reads a value that is not a string".into()),
                    }
                }
                Some(Value::String(joined))
            }
            Some("IntToDecimalString") => Some(Value::String(lua_tostring(
                value_of(&values, expression.get("value")).as_ref(),
            ))),
            _ => Some(trigger_value.clone()),
        };
        values.insert(lua_tostring(expression.get("id")), value);
    }

    let template = &operation["template"];
    let mut ids: HashMap<String, Value> = HashMap::new();
    let mut used = HashSet::new();
    for actor in items(template.get("actors")) {
        let id = value_of(&values, actor.get("id"));
        let fresh = id
            .as_ref()
            .and_then(|id| text(Some(id)))
            .filter(|id| !used.contains(*id))
            .map(str::to_owned);
        let Some(fresh) = fresh else {
            return Err(format!(
                "materialized endpoint id is absent or duplicate {}",
                lua_tostring(id.as_ref())
            ));
        };
        used.insert(fresh.clone());
        ids.insert(slot_key(actor.get("slot")), Value::String(fresh));
    }

    let mut types = match template.get("types") {
        Some(Value::Object(types)) => types.clone(),
        _ => Map::new(),
    };
    let mut declare = |port: &Value| {
        if let (Some(id), Some(descriptor)) = (
            port.get("type_id").and_then(Value::as_str),
            port.get("type"),
        ) {
            types.insert(id.to_owned(), descriptor.clone());
        }
    };

    let mut actors = Vec::new();
    let mut actor_slots: HashMap<String, usize> = HashMap::new();
    for source in items(template.get("actors")) {
        let input = port_value(source.get("input").unwrap_or(&Value::Null), &ids);
        declare(&input);
        let outputs: Vec<Value> = items(source.get("outputs"))
            .iter()
            .map(|output| port_value(output, &ids))
            .collect();
        outputs.iter().for_each(&mut declare);
        let mut params = source.get("params").cloned().unwrap_or(Value::Null);
        for binding in items(source.get("parameter_bindings")) {
            set_path(
                &mut params,
                items(binding.get("path")),
                value_of(&values, binding.get("value")),
            )?;
        }
        let mut actor = Map::new();
        actor.insert(
            "id".into(),
            ids.get(&slot_key(source.get("slot")))
                .cloned()
                .unwrap_or(Value::Null),
        );
        for key in ["factory", "type_arguments"] {
            if let Some(field) = source.get(key) {
                actor.insert(key.into(), field.clone());
            }
        }
        actor.insert("params".into(), params);
        actor.insert("input".into(), input);
        actor.insert("outputs".into(), Value::Array(outputs));
        actor_slots.insert(lua_tostring(source.get("slot")), actors.len());
        actors.push(Value::Object(actor));
    }

    for relocation in items(template.get("actor_reference_relocations")) {
        let slot = lua_tostring(relocation.pointer("/actor/slot"));
        let Some(actor) = actor_slots
            .get(&slot)
            .and_then(|index| actors.get_mut(*index))
        else {
            return Err("actor reference relocation path is absent".into());
        };
        let path = items(relocation.get("path"));
        let params = &mut actor["params"];
        let Some(current) = get_mut_path(params, path).map(|current| current.clone()) else {
            return Err("actor reference relocation path is absent".into());
        };
        let relocated = if relocation.get("shape").and_then(Value::as_str) == Some("actor_id") {
            ids.get(&slot_key(Some(&current)))
                .cloned()
                .ok_or_else(|| "actor relocation names unknown slot".to_owned())?
        } else {
            let mut result = Vec::new();
            for slot in items(Some(&current)) {
                result.push(
                    ids.get(&slot_key(Some(slot)))
                        .cloned()
                        .ok_or_else(|| "actor relocation names unknown slot".to_owned())?,
                );
            }
            Value::Array(result)
        };
        set_path(params, path, Some(relocated))?;
    }

    let mut routes = Vec::new();
    for source in items(template.get("routes")) {
        let from = port_value(source.get("from").unwrap_or(&Value::Null), &ids);
        let to = port_value(source.get("to").unwrap_or(&Value::Null), &ids);
        declare(&from);
        declare(&to);
        routes.push(json!({
            "id": edge_id(&from, &to),
            "from": from,
            "to": to,
            "transforms": source.get("transforms").cloned().unwrap_or(Value::Null),
        }));
    }

    let mut messages = Vec::new();
    for source in items(template.get("messages")) {
        let to = port_value(source.get("to").unwrap_or(&Value::Null), &ids);
        declare(&to);
        let content = source.get("content").unwrap_or(&Value::Null);
        let static_value = content
            .get("value")
            .filter(|_| content.get("constructor").and_then(Value::as_str) == Some("Static"))
            .filter(|value| value != &&Value::Bool(false));
        let content = match static_value {
            Some(value) => value.clone(),
            None => {
                let mut wrapped = Map::new();
                if let Some(wire) = to.get("wire") {
                    wrapped.insert("kind".into(), wire.clone());
                }
                if let Some(value) = value_of(&values, content.get("value")) {
                    wrapped.insert("value".into(), value);
                }
                Value::Object(wrapped)
            }
        };
        let mut message = Map::new();
        message.insert("to".into(), to);
        for key in ["transforms", "semantic_type", "semantic_type_id"] {
            if let Some(field) = source.get(key) {
                message.insert(key.into(), field.clone());
            }
        }
        message.insert("content".into(), content);
        messages.push(Value::Object(message));
    }

    let mut nodes = Vec::new();
    for source in items(template.get("nodes")) {
        let path: Vec<Value> = items(source.get("path"))
            .iter()
            .map(|segment| {
                let raw = segment.pointer("/value/value");
                if segment.get("constructor").and_then(Value::as_str) == Some("BoundPathSegment") {
                    value_of(&values, raw).unwrap_or(Value::Null)
                } else {
                    raw.cloned().unwrap_or(Value::Null)
                }
            })
            .collect();
        let members: Vec<Value> = items(source.get("members"))
            .iter()
            .map(|member| {
                ids.get(&slot_key(member.get("slot")))
                    .cloned()
                    .unwrap_or(Value::Null)
            })
            .collect();
        nodes.push(json!({"path": path, "members": members}));
    }

    Ok(json!({
        "types": types,
        "actors": actors,
        "routes": routes,
        "messages": messages,
        "nodes": nodes,
        "kills": [],
    }))
}

fn pointer_escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests;
