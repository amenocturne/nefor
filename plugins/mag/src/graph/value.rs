//! Typed arrivals: the value record that travels a graph edge.
//!
//! Only the runtime constructs a [`TypedArrival`]; factory payload fields are
//! copied as data and never become semantic authority. Holding a
//! `TypedArrival` is the proof that a value crossed a trusted boundary.

use serde_json::{Map, Value};

/// Lets the host reject the tool batch an arrival answers. Topology only
/// carries it and reports when nothing consumes the arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DiscardToken(pub(crate) u64);

/// Lets the host reject a deferred reply the arrival is waiting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RejectToken(pub(crate) u64);

/// Identifies a private-feedback claim the host holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FeedbackToken(pub(crate) u64);

/// Feedback that only one destination may consume privately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivateFeedback {
    pub(crate) token: FeedbackToken,
    /// The actor that may claim the feedback.
    pub(crate) destination: String,
}

/// Host-owned handles an arrival carries through routing. They are opaque to
/// the runtime: topology decides which transformed arrival keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Transport {
    pub(crate) discard_tool_batch: Option<DiscardToken>,
    pub(crate) private_feedback: Option<PrivateFeedback>,
    pub(crate) reject_deferred: Option<RejectToken>,
}

/// A factory's status projection of an output (`{kind, value, ...}`),
/// transformed in parallel with the live value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Observation(Map<String, Value>);

impl Observation {
    pub(crate) fn new(fields: Map<String, Value>) -> Self {
        Self(fields)
    }

    /// An observation of exactly `kind` and `value`; absent parts are omitted.
    pub(crate) fn of(kind: Option<Value>, value: Option<Value>) -> Self {
        let mut fields = Map::new();
        if let Some(kind) = kind {
            fields.insert("kind".into(), kind);
        }
        if let Some(value) = value {
            fields.insert("value".into(), value);
        }
        Self(fields)
    }

    pub(crate) fn kind(&self) -> Option<&Value> {
        self.0.get("kind")
    }

    pub(crate) fn value(&self) -> Option<&Value> {
        self.0.get("value")
    }

    pub(crate) fn fields(&self) -> &Map<String, Value> {
        &self.0
    }

    /// The same observation with its value replaced (or removed by `None`).
    pub(crate) fn with_value(&self, value: Option<Value>) -> Self {
        let mut fields = self.0.clone();
        match value {
            Some(value) => fields.insert("value".into(), value),
            None => fields.remove("value"),
        };
        Self(fields)
    }
}

/// Where an observation's parts sit inside the value: an assembled product's
/// per-slot observations, or a constructor payload wrapping an inner shape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ObservationShape {
    /// One entry per product slot; `None` marks a slot without an observation.
    Slots(Vec<Option<ObservationSlot>>),
    Payload(Box<ObservationShape>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObservationSlot {
    pub(crate) kind: Option<Value>,
    pub(crate) shape: Option<ObservationShape>,
}

/// One trusted value on one edge.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TypedArrival {
    pub(crate) arrival_id: String,
    pub(crate) from: Option<String>,
    pub(crate) edge_id: Option<String>,
    pub(crate) type_id: String,
    pub(crate) r#type: Value,
    pub(crate) declared_type_id: String,
    pub(crate) declared_type: Value,
    pub(crate) constructor_id: Option<String>,
    pub(crate) protocol_wire: String,
    /// The product slot this arrival fills, or `-1` for a whole value.
    pub(crate) product_position: i64,
    pub(crate) payload: Value,
    pub(crate) observation: Option<Observation>,
    pub(crate) observation_shape: Option<ObservationShape>,
    pub(crate) control_metadata: Option<Value>,
    pub(crate) collection_seq: Option<u64>,
    pub(crate) transport: Transport,
}

/// The fields a boundary supplies to build an arrival. `declared_type(_id)`
/// default to the actual type and `product_position` to a whole value.
#[derive(Debug, Clone, Default)]
pub(crate) struct ArrivalFields {
    pub(crate) arrival_id: String,
    pub(crate) from: Option<String>,
    pub(crate) edge_id: Option<String>,
    pub(crate) type_id: String,
    pub(crate) r#type: Value,
    pub(crate) declared_type_id: Option<String>,
    pub(crate) declared_type: Option<Value>,
    pub(crate) constructor_id: Option<String>,
    pub(crate) protocol_wire: String,
    pub(crate) product_position: Option<i64>,
    pub(crate) payload: Value,
    pub(crate) observation: Option<Observation>,
    pub(crate) observation_shape: Option<ObservationShape>,
    pub(crate) discard_tool_batch: Option<DiscardToken>,
    pub(crate) control_metadata: Option<Value>,
    pub(crate) collection_seq: Option<u64>,
}

/// The compiled destination of a routed arrival.
#[derive(Debug, Clone, Default)]
pub(crate) struct RoutedDestination {
    pub(crate) actor: Option<String>,
    pub(crate) wire: String,
    pub(crate) edge_id: Option<String>,
    pub(crate) destination_type_id: Option<String>,
    pub(crate) product_position: Option<i64>,
}

impl TypedArrival {
    /// An arrival the runtime injects; its edge defaults to `initial:<id>`.
    pub(crate) fn initial(mut fields: ArrivalFields) -> Self {
        if fields.edge_id.is_none() {
            fields.edge_id = Some(format!("initial:{}", fields.arrival_id));
        }
        Self::build(fields)
    }

    /// An arrival built from a checked factory output.
    pub(crate) fn factory(fields: ArrivalFields) -> Self {
        Self::build(fields)
    }

    /// This arrival re-addressed to a compiled destination. Observation and
    /// transport handles stay behind with the source.
    pub(crate) fn routed(&self, destination: &RoutedDestination, declared_type: Value) -> Self {
        let edge_id = destination.edge_id.clone().unwrap_or_else(|| {
            format!(
                "legacy:{}:{}",
                self.from.as_deref().unwrap_or("nil"),
                destination.actor.as_deref().unwrap_or("nil")
            )
        });
        Self::build(ArrivalFields {
            arrival_id: self.arrival_id.clone(),
            from: self.from.clone(),
            edge_id: Some(edge_id),
            type_id: self.type_id.clone(),
            r#type: self.r#type.clone(),
            declared_type_id: destination.destination_type_id.clone(),
            declared_type: Some(declared_type),
            constructor_id: self.constructor_id.clone(),
            protocol_wire: destination.wire.clone(),
            product_position: destination.product_position,
            payload: self.payload.clone(),
            control_metadata: self.control_metadata.clone(),
            collection_seq: self.collection_seq,
            ..ArrivalFields::default()
        })
    }

    fn build(fields: ArrivalFields) -> Self {
        Self {
            declared_type_id: fields
                .declared_type_id
                .unwrap_or_else(|| fields.type_id.clone()),
            declared_type: fields
                .declared_type
                .unwrap_or_else(|| fields.r#type.clone()),
            arrival_id: fields.arrival_id,
            from: fields.from,
            edge_id: fields.edge_id,
            type_id: fields.type_id,
            r#type: fields.r#type,
            constructor_id: fields.constructor_id,
            protocol_wire: fields.protocol_wire,
            product_position: fields.product_position.unwrap_or(-1),
            payload: fields.payload,
            observation: fields.observation,
            observation_shape: fields.observation_shape,
            control_metadata: fields.control_metadata,
            collection_seq: fields.collection_seq,
            transport: Transport {
                discard_tool_batch: fields.discard_tool_batch,
                ..Transport::default()
            },
        }
    }

    /// The payload's `value` and its semantic counterpart, which falls back
    /// to `value` when the payload carries no separate `semantic_value`.
    pub(crate) fn payload_values(&self) -> (Option<&Value>, Option<&Value>) {
        let value = self.payload_field("value");
        let semantic = self.payload_field("semantic_value").or(value);
        (value, semantic)
    }

    pub(crate) fn payload_field(&self, field: &str) -> Option<&Value> {
        self.payload
            .as_object()
            .and_then(|payload| payload.get(field))
    }

    /// The DynamicList protocol marker, when the payload carries one.
    pub(crate) fn dynamic(&self) -> Option<&Value> {
        self.payload_field("dynamic")
            .filter(|dynamic| **dynamic != Value::Bool(false))
    }

    /// Whether the payload is a completed DynamicList stream.
    pub(crate) fn dynamic_complete(&self) -> bool {
        self.dynamic()
            .and_then(|dynamic| dynamic.get("kind"))
            .and_then(Value::as_str)
            == Some("complete")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields(arrival_id: &str) -> ArrivalFields {
        ArrivalFields {
            arrival_id: arrival_id.into(),
            from: Some("producer".into()),
            type_id: "a-id".into(),
            r#type: json!({"kind":"primitive","name":"String"}),
            protocol_wire: "out.Value".into(),
            payload: json!({"value": "v"}),
            ..ArrivalFields::default()
        }
    }

    #[test]
    fn build_defaults_declared_type_and_whole_position() {
        let arrival = TypedArrival::factory(fields("a1"));
        assert_eq!(arrival.declared_type_id, "a-id");
        assert_eq!(arrival.declared_type, arrival.r#type);
        assert_eq!(arrival.product_position, -1);
        assert_eq!(arrival.edge_id, None);
    }

    #[test]
    fn initial_arrivals_get_an_initial_edge() {
        let arrival = TypedArrival::initial(fields("initial:1"));
        assert_eq!(arrival.edge_id.as_deref(), Some("initial:initial:1"));
    }

    #[test]
    fn routed_arrivals_take_the_destination_and_drop_transport() {
        let mut source = TypedArrival::factory(fields("a1"));
        source.transport.discard_tool_batch = Some(DiscardToken(3));
        source.observation = Some(Observation::of(Some(json!("status")), None));
        let routed = source.routed(
            &RoutedDestination {
                actor: Some("pair".into()),
                wire: "in.Pair".into(),
                edge_id: None,
                destination_type_id: Some("pair-id".into()),
                product_position: Some(1),
            },
            json!({"kind":"primitive","name":"Int"}),
        );
        assert_eq!(routed.edge_id.as_deref(), Some("legacy:producer:pair"));
        assert_eq!(routed.protocol_wire, "in.Pair");
        assert_eq!(routed.declared_type_id, "pair-id");
        assert_eq!(routed.product_position, 1);
        assert_eq!(routed.transport, Transport::default());
        assert_eq!(routed.observation, None);
    }

    #[test]
    fn semantic_value_falls_back_to_value() {
        let mut arrival = TypedArrival::factory(fields("a1"));
        assert_eq!(
            arrival.payload_values(),
            (Some(&json!("v")), Some(&json!("v")))
        );
        arrival.payload = json!({"value": 1, "semantic_value": 2});
        assert_eq!(arrival.payload_values(), (Some(&json!(1)), Some(&json!(2))));
    }
}
