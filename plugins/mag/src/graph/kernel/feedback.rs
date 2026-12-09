//! Facts about the graph the work host used to ask for through callbacks:
//! where stock tool feedback goes, and which image references a result holds.

use serde_json::{json, Map, Value};

use super::super::inventory::{Inventory, Lifecycle};
use super::super::topology::{Port, Topology, Transform};

pub(crate) const TOOL_HANDLE: &str = "generic-tool.ToolHandle";
const MODEL_INPUT: &str = "nefor.model.Input";

fn named(descriptor: &Value) -> Option<&str> {
    descriptor.get("name").and_then(Value::as_str)
}

fn observes(port: &Port, sender: &str, wire: &str) -> bool {
    port.actor == sender && port.wire == wire
}

/// The model actor a run-tool's ToolHandle feeds through an exclusive stock
/// `EmptyNudgeRound` then `Pack Right` edge, or `None`. This proves only the
/// topology; it never permits discarding a live value.
pub(crate) fn stock_right_destination(
    topology: &Topology,
    inventory: &Inventory<'_>,
    operations: &[Value],
    sender: &str,
    declared_type_id: &str,
) -> Option<String> {
    let actor = inventory.get(sender)?;
    if actor.state() == Lifecycle::Dead || actor.factory != "nefor.factory.run-tool" {
        return None;
    }
    if topology.has_result_leaf(sender, TOOL_HANDLE) {
        return None;
    }
    let operation_observes = operations.iter().any(|operation| {
        let on = &operation["on"];
        on.pointer("/endpoint/constructor").and_then(Value::as_str) == Some("ActorEndpoint")
            && on.pointer("/endpoint/value/id").and_then(Value::as_str) == Some(sender)
            && on.get("wire").and_then(Value::as_str) == Some(TOOL_HANDLE)
    });
    if operation_observes {
        return None;
    }
    // Routing matches the sender and wire before running transforms; even a
    // differently typed candidate edge rules out exclusive ownership.
    let mut candidates = topology
        .routes()
        .iter()
        .filter(|route| observes(&route.from, sender, TOOL_HANDLE));
    let edge = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    if edge.from.type_id != declared_type_id
        || named(&edge.from.r#type) != Some("nefor.wire.ToolHandle")
    {
        return None;
    }
    let id = edge.to.actor.as_str();
    let receiver = inventory.get(id)?;
    if receiver.state() == Lifecycle::Dead
        || receiver.factory != "nefor.factory.model-turn"
        || edge.to.wire != MODEL_INPUT
        || named(&edge.to.r#type) != Some("nefor.turn.ModelInput")
    {
        return None;
    }
    let input = receiver.input.as_ref().and_then(Port::from_json)?;
    if !observes(&input, id, MODEL_INPUT) || input.type_id != edge.to.type_id {
        return None;
    }
    let [Transform::EmptyNudgeRound { feedback, round }, Transform::Pack {
        owner,
        payload,
        constructor,
    }] = edge.transforms.as_slice()
    else {
        return None;
    };
    (named(feedback) == Some("nefor.wire.ToolHandle")
        && named(round) == Some("nefor.turn.Round")
        && constructor == "Right"
        && named(owner) == Some("nefor.turn.ModelInput")
        && named(payload) == Some("nefor.turn.Round"))
    .then(|| id.to_owned())
}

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
            // Keys in sorted order, as the Lua kernel walks them, so the
            // references come out in the same order.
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
