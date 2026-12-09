//! The input-contract firing machine: one pure state machine per typed input
//! port.
//!
//! Firing is a type fact, symmetric to routing: output types decide where
//! values go, input types decide when an actor runs. A single input fires per
//! value, and a product once every slot holds a value or a whole product
//! arrives. The machine knows nothing of the inventory or routing; it is fed
//! typed arrivals and yields activations.
//!
//! **A product slot is an incoming edge, not a bare type.** A slot is a
//! compiled edge and the product position it fills, so two values on one edge
//! queue in one slot (per-slot FIFO) instead of passing for a complete set.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde_json::Value;

use super::shape::Shape;
use super::value::TypedArrival;

/// One incoming edge that owns a product slot: the compiled edge and the
/// product position it fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotEdge {
    pub(crate) edge_id: String,
    pub(crate) product_position: i64,
}

/// How a typed input fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputKind {
    /// Per value.
    Single,
    /// Per complete set of slots, or per whole product.
    Product,
}

impl InputKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            InputKind::Single => "single",
            InputKind::Product => "product",
        }
    }
}

/// The compiled input type of a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SemanticInput {
    /// The identity a whole-product arrival must carry to fire at once.
    pub(crate) input_type_id: String,
    pub(crate) kind: InputKind,
}

/// One value inside an activation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActivationMessage {
    pub(crate) from: Option<String>,
    pub(crate) tag: String,
    pub(crate) message: Value,
    pub(crate) arrival: TypedArrival,
}

impl ActivationMessage {
    fn of(arrival: &TypedArrival) -> Self {
        Self {
            from: arrival.from.clone(),
            tag: arrival.protocol_wire.clone(),
            message: arrival.payload.clone(),
            arrival: arrival.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Activation {
    pub(crate) shape: InputKind,
    /// A product that arrived whole rather than assembled from slots; its one
    /// message carries the whole value.
    pub(crate) whole: bool,
    pub(crate) messages: Vec<ActivationMessage>,
}

#[derive(Debug, Clone)]
pub(crate) struct FiringMachine {
    kind: InputKind,
    tags: HashSet<String>,
    input_type_id: String,
    queues: BTreeMap<i64, VecDeque<ActivationMessage>>,
    edge_positions: HashMap<String, i64>,
}

impl FiringMachine {
    /// Builds the machine of one input port. The declared shape gives the
    /// tags the port accepts; `slot_edges` matter only for a product.
    pub(crate) fn build(
        input_shape: &Shape,
        slot_edges: &[SlotEdge],
        semantic: SemanticInput,
    ) -> Self {
        let mut queues = BTreeMap::new();
        let mut edge_positions = HashMap::new();
        if semantic.kind == InputKind::Product {
            for edge in slot_edges.iter().filter(|edge| edge.product_position >= 0) {
                queues
                    .entry(edge.product_position)
                    .or_insert_with(VecDeque::new);
                edge_positions.insert(edge.edge_id.clone(), edge.product_position);
            }
        }
        Self {
            kind: semantic.kind,
            tags: input_shape.tags().iter().cloned().collect(),
            input_type_id: semantic.input_type_id,
            queues,
            edge_positions,
        }
    }

    /// Whether an arriving `tag` belongs to this port at all, independent of
    /// readiness.
    pub(crate) fn accepts(&self, tag: &str) -> bool {
        self.tags.contains(tag)
    }

    /// Offers one arrival and returns the activations it releases: exactly
    /// one for a single value or a whole product, and for product slots one
    /// per complete set now available (a backlog can release several).
    pub(crate) fn offer(&mut self, arrival: &TypedArrival) -> Vec<Activation> {
        if self.kind == InputKind::Single {
            return vec![Activation {
                shape: InputKind::Single,
                whole: false,
                messages: vec![ActivationMessage::of(arrival)],
            }];
        }
        if arrival.product_position == -1 && arrival.type_id == self.input_type_id {
            return vec![Activation {
                shape: InputKind::Product,
                whole: true,
                messages: vec![ActivationMessage::of(arrival)],
            }];
        }
        let position = arrival
            .edge_id
            .as_ref()
            .and_then(|edge_id| self.edge_positions.get(edge_id));
        if position != Some(&arrival.product_position) {
            return Vec::new();
        }
        let Some(queue) = self.queues.get_mut(&arrival.product_position) else {
            return Vec::new();
        };
        queue.push_back(ActivationMessage::of(arrival));
        drain(self.queues.values_mut().collect())
    }
}

/// Pops one message from every slot, in slot order, while every slot holds one.
fn drain(mut slots: Vec<&mut VecDeque<ActivationMessage>>) -> Vec<Activation> {
    let mut activations = Vec::new();
    while !slots.is_empty() && slots.iter().all(|queue| !queue.is_empty()) {
        let messages = slots
            .iter_mut()
            .filter_map(|queue| queue.pop_front())
            .collect();
        activations.push(Activation {
            shape: InputKind::Product,
            whole: false,
            messages,
        });
    }
    activations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::value::{ArrivalFields, RoutedDestination};
    use serde_json::json;

    fn offered(from: &str, tag: &str) -> TypedArrival {
        TypedArrival::factory(ArrivalFields {
            arrival_id: format!("{from}:{tag}"),
            from: Some(from.into()),
            type_id: tag.into(),
            r#type: json!({"kind":"primitive","name":"Unit"}),
            protocol_wire: tag.into(),
            payload: json!({}),
            ..ArrivalFields::default()
        })
    }

    #[test]
    fn typed_products_fill_compiled_positions_and_fire_whole_values_alone() {
        let pair = json!({"kind":"product","items":[
            {"kind":"named","name":"test.A","arguments":[]},
            {"kind":"named","name":"test.B","arguments":[]}]});
        let mut machine = FiringMachine::build(
            &Shape::product(vec!["in.Pair".into(), "in.Pair".into()]).unwrap(),
            &[
                SlotEdge {
                    edge_id: "edge-a".into(),
                    product_position: 0,
                },
                SlotEdge {
                    edge_id: "edge-b".into(),
                    product_position: 1,
                },
            ],
            SemanticInput {
                input_type_id: "pair-id".into(),
                kind: InputKind::Product,
            },
        );
        let arrival = |id: &str, edge: &str, type_id: &str, position: i64, value: &str| {
            TypedArrival::factory(ArrivalFields {
                arrival_id: id.into(),
                from: Some("producer".into()),
                edge_id: Some("factory".into()),
                type_id: type_id.into(),
                r#type: pair.clone(),
                constructor_id: Some(type_id.into()),
                protocol_wire: "out.Value".into(),
                payload: json!({"value": value}),
                ..ArrivalFields::default()
            })
            .routed(
                &RoutedDestination {
                    actor: Some("pair".into()),
                    wire: "in.Pair".into(),
                    edge_id: Some(edge.into()),
                    destination_type_id: None,
                    product_position: Some(position),
                },
                pair.clone(),
            )
        };

        assert_eq!(
            machine
                .offer(&arrival("a1", "edge-a", "a-id", 0, "A1"))
                .len(),
            0
        );
        let whole = machine.offer(&arrival("whole", "whole-edge", "pair-id", -1, "whole"));
        assert_eq!(whole.len(), 1, "a whole product fires immediately");
        assert!(whole[0].whole);
        let assembled = machine.offer(&arrival("b3", "edge-b", "b-id", 1, "B3"));
        assert_eq!(
            assembled.len(),
            1,
            "queued components assemble independently of whole values"
        );
        assert_eq!(assembled[0].messages[0].message["value"], "A1");
        assert_eq!(assembled[0].messages[1].message["value"], "B3");

        let first = arrival("equal-1", "edge-a", "a-id", 0, "same");
        let second = arrival("equal-2", "edge-a", "a-id", 0, "same");
        assert_ne!(first.arrival_id, second.arrival_id);
        assert_eq!(
            machine.offer(&first).len(),
            0,
            "one edge cannot fill another position"
        );
        assert_eq!(
            machine.offer(&second).len(),
            0,
            "a second value on one edge queues"
        );
        assert_eq!(
            machine
                .offer(&arrival("wrong", "edge-a", "b-id", 1, "x"))
                .len(),
            0,
            "an edge offering a position it does not own is ignored"
        );
        assert_eq!(
            machine.offer(&arrival("b4", "edge-b", "b-id", 1, "B4"))[0].messages[0]
                .arrival
                .arrival_id,
            "equal-1"
        );
    }

    #[test]
    fn typed_single_ports_fire_per_value_whatever_the_declared_shape() {
        let mut machine = FiringMachine::build(
            &Shape::union(vec!["A.T".into(), "B.T".into()]).unwrap(),
            &[],
            SemanticInput {
                input_type_id: "x".into(),
                kind: InputKind::Single,
            },
        );
        let fired = machine.offer(&offered("s", "Other"));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].shape, InputKind::Single);
    }
}
