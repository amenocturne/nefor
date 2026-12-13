//! Checking a node's output against its declared output port before it
//! becomes a typed arrival: the port, the ADT constructor, and for
//! semantic-strict actors the canonical value and the DynamicList protocol.

use serde_json::{Map, Value};

use super::super::semantic;
use super::super::value::ArrivalFields;
use super::{DynamicRoute, DynamicStream, Routing, WorkHost};

const DYNAMIC_LIST: &str = "nefor.dynamic.DynamicList";

/// The item type of `nefor.dynamic.DynamicList<T>`.
fn dynamic_item_type(descriptor: &Value) -> Option<&Value> {
    let arguments = descriptor.get("arguments")?.as_array()?;
    (descriptor.get("kind").and_then(Value::as_str) == Some("named")
        && descriptor.get("name").and_then(Value::as_str) == Some(DYNAMIC_LIST)
        && arguments.len() == 1)
        .then(|| &arguments[0])
}

/// A non-negative integral number, as Lua's `n >= 0 and n % 1 == 0` reads it.
fn whole_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| *number >= 0.0 && number.fract() == 0.0)
}

fn present(payload: &Value, field: &str) -> Option<Value> {
    payload.get(field).cloned()
}

impl<H: WorkHost> Routing<'_, H> {
    /// The arrival fields of an output `payload` on `wire`, or the error that
    /// fails the run.
    pub(super) fn factory_output_fields(
        &mut self,
        id: &str,
        wire: Option<&str>,
        payload: &Value,
    ) -> Result<ArrivalFields, String> {
        let shown_wire = wire.unwrap_or("nil");
        let actor = self.inventory.get(id);
        let mut endpoint = None;
        let outputs = actor
            .and_then(|actor| actor.outputs.as_ref())
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for output in outputs {
            if output.get("wire").and_then(Value::as_str) == wire {
                if endpoint.is_some() {
                    return Err(format!(
                        "actor '{id}' emitted ambiguous output wire '{shown_wire}'"
                    ));
                }
                endpoint = Some(output);
            }
        }
        let declared = endpoint.and_then(|endpoint| {
            let type_id = endpoint.get("type_id").and_then(Value::as_str)?;
            let descriptor = endpoint
                .get("type")
                .filter(|ty| ty.is_object() || ty.is_array())?;
            Some((type_id.to_owned(), descriptor.clone()))
        });
        let (Some((type_id, descriptor)), Some(actor)) = (declared, actor) else {
            return Err(format!(
                "actor '{id}' emitted undeclared typed output wire '{shown_wire}'"
            ));
        };
        let semantic_strict = actor.semantic_strict || self.registry.send(&actor.factory).is_some();
        let value = payload.get("value");
        let semantic_value = payload.get("semantic_value").or(value);
        let mut constructor_id = None;
        let mut constructor_payload = None;
        if descriptor.get("kind").and_then(Value::as_str) == Some("adt") {
            let constructor = value
                .filter(|value| value.is_object() || value.is_array())
                .and_then(|wrapped| wrapped.get("constructor"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    format!("actor '{id}' emitted an ADT without a canonical constructor")
                })?;
            let selected = semantic::constructor(&descriptor, constructor).map_err(|_| {
                format!("actor '{id}' emitted constructor '{constructor}' outside its declared ADT")
            })?;
            constructor_id = Some(selected.id);
            constructor_payload = Some(selected.payload);
        }
        let dynamic_item =
            dynamic_item_type(constructor_payload.as_ref().unwrap_or(&descriptor)).cloned();
        if semantic_strict {
            match &dynamic_item {
                Some(item_type) => self.check_dynamic(id, shown_wire, payload, item_type)?,
                None if value.is_none() => {
                    return Err(format!(
                        "actor '{id}' emitted no canonical semantic value on '{shown_wire}'"
                    ));
                }
                None => {}
            }
            if dynamic_item.is_none() {
                let checked = semantic_value.unwrap_or(&Value::Null);
                let detail = match semantic::violation(&descriptor, checked) {
                    Ok(None) => None,
                    Ok(Some(detail)) => Some(detail),
                    Err(error) => Some(format!("semantic validation failed: {error}")),
                };
                if let Some(detail) = detail {
                    return Err(format!(
                        "actor '{id}' emitted malformed semantic value on '{shown_wire}': {detail}"
                    ));
                }
            }
        }
        let routed_payload = if semantic_strict {
            // Keep provider turns and dynamic delivery metadata outside the
            // value, and drop raw result metadata.
            let mut routed = Map::new();
            routed.insert("kind".into(), Value::String(shown_wire.to_owned()));
            if let Some(value) = value {
                routed.insert("value".into(), value.clone());
            }
            for field in ["messages", "dynamic", "semantic_value"] {
                if let Some(present) = payload.get(field) {
                    routed.insert(field.into(), present.clone());
                }
            }
            Value::Object(routed)
        } else {
            match payload {
                Value::Object(fields)
                    if fields.contains_key("control_metadata")
                        || fields.contains_key("collection_seq") =>
                {
                    let mut routed = fields.clone();
                    routed.remove("control_metadata");
                    routed.remove("collection_seq");
                    Value::Object(routed)
                }
                _ => payload.clone(),
            }
        };
        Ok(ArrivalFields {
            arrival_id: String::new(),
            from: Some(id.to_owned()),
            edge_id: Some(format!("factory:{id}:{shown_wire}")),
            declared_type_id: Some(type_id.clone()),
            declared_type: Some(descriptor.clone()),
            type_id,
            r#type: descriptor,
            constructor_id,
            protocol_wire: shown_wire.to_owned(),
            product_position: Some(-1),
            payload: routed_payload,
            control_metadata: present(payload, "control_metadata"),
            collection_seq: payload.get("collection_seq").and_then(Value::as_u64),
            ..ArrivalFields::default()
        })
    }

    /// Checks one DynamicList protocol event and advances the wire's stream:
    /// contiguous items of one collection, then a completion counting them.
    fn check_dynamic(
        &mut self,
        id: &str,
        wire: &str,
        payload: &Value,
        item_type: &Value,
    ) -> Result<(), String> {
        let protocol = payload
            .get("dynamic")
            .filter(|dynamic| dynamic.is_object() || dynamic.is_array());
        let collection = protocol
            .and_then(|protocol| protocol.get("collection"))
            .and_then(Value::as_str);
        let kind = protocol
            .and_then(|protocol| protocol.get("kind"))
            .and_then(Value::as_str);
        let sequence = payload
            .get("collection_seq")
            .and_then(Value::as_u64)
            .filter(|sequence| *sequence >= 1);
        let (Some(protocol), Some(collection), Some(sequence), Some(kind @ ("item" | "complete"))) =
            (protocol, collection, sequence, kind)
        else {
            return Err(format!(
                "actor '{id}' emitted an invalid DynamicList protocol event on '{wire}'"
            ));
        };
        let value = payload.get("value");
        if kind == "item" {
            let index = whole_number(protocol.get("index"));
            let Some(value) = value.filter(|_| index.is_some()) else {
                return Err(format!(
                    "actor '{id}' emitted an invalid DynamicList item on '{wire}'"
                ));
            };
            // Lua's `type(v) == "table" and v.value or v`.
            let item_value = match payload.get("semantic_value") {
                Some(semantic_value) => semantic_value,
                None => value
                    .get("value")
                    .filter(|inner| !matches!(inner, Value::Bool(false)))
                    .unwrap_or(value),
            };
            if !matches!(semantic::violation(item_type, item_value), Ok(None)) {
                return Err(format!(
                    "actor '{id}' emitted a malformed DynamicList item on '{wire}'"
                ));
            }
        }
        let route: &mut DynamicRoute = self
            .nodes
            .dynamic_streams
            .entry(id.to_owned())
            .or_default()
            .entry(wire.to_owned())
            .or_default();
        if sequence <= route.cursor {
            return Err(format!(
                "actor '{id}' emitted after DynamicList completion on '{wire}'"
            ));
        }
        let stream = route.active.get_or_insert_with(|| DynamicStream {
            collection: collection.to_owned(),
            sequence,
            next_index: 0,
        });
        if stream.collection != collection || stream.sequence != sequence {
            return Err(format!(
                "actor '{id}' changed DynamicList collection on '{wire}'"
            ));
        }
        if kind == "item" {
            if whole_number(protocol.get("index")) != Some(stream.next_index as f64) {
                return Err(format!(
                    "actor '{id}' emitted a noncontiguous DynamicList item on '{wire}'"
                ));
            }
            stream.next_index += 1;
        } else if whole_number(protocol.get("count")) != Some(stream.next_index as f64) {
            return Err(format!(
                "actor '{id}' emitted an invalid DynamicList completion on '{wire}'"
            ));
        } else {
            route.cursor = sequence;
            route.active = None;
        }
        Ok(())
    }
}
