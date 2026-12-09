//! The input-contract firing machine: one pure state machine per declared
//! input port.
//!
//! Firing is a type fact, symmetric to routing: output types decide where
//! values go, input types decide when an actor runs. A single input fires per
//! value, a union on any variant, and a product once every slot holds a
//! value. The machine knows nothing of the inventory or routing; it is fed
//! typed arrivals and yields activations.
//!
//! **A product slot is an incoming edge, not a bare type.** `(Unit + Unit)`
//! fed by two distinct upstreams fills two slots, while two values from the
//! same upstream queue in one slot (per-slot FIFO) instead of passing for a
//! complete set.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde_json::Value;

use super::shape::{Shape, ShapeKind};
use super::value::TypedArrival;

/// One incoming edge that owns a product slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SlotEdge {
    /// An untyped port's slot, keyed by sender and tag.
    Sender { sender: Option<String>, tag: String },
    /// A typed port's slot: the compiled edge and the product position it fills.
    Position {
        edge_id: String,
        product_position: i64,
    },
}

/// The compiled input type of a typed port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SemanticInput {
    /// The identity a whole-product arrival must carry to fire at once.
    pub(crate) input_type_id: String,
    /// Overrides the kind read from the declared shape.
    pub(crate) kind: Option<ShapeKind>,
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
    pub(crate) shape: ShapeKind,
    /// A product that arrived whole rather than assembled from slots; its one
    /// message carries the whole value.
    pub(crate) whole: bool,
    pub(crate) messages: Vec<ActivationMessage>,
}

#[derive(Debug, Clone)]
enum Slots {
    BySender {
        order: Vec<String>,
        queues: HashMap<String, VecDeque<ActivationMessage>>,
    },
    ByPosition {
        input_type_id: String,
        queues: BTreeMap<i64, VecDeque<ActivationMessage>>,
        edge_positions: HashMap<String, i64>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct FiringMachine {
    kind: ShapeKind,
    tags: HashSet<String>,
    slots: Slots,
}

impl FiringMachine {
    /// Builds the machine of one input port. `slot_edges` matter only for a
    /// product; a typed port takes `Position` edges, an untyped one `Sender`
    /// edges, and the other variant is ignored.
    pub(crate) fn build(
        input_shape: &Shape,
        slot_edges: &[SlotEdge],
        semantic: Option<SemanticInput>,
    ) -> Self {
        let kind = semantic
            .as_ref()
            .and_then(|semantic| semantic.kind)
            .unwrap_or_else(|| input_shape.kind());
        let tags = input_shape.tags().iter().cloned().collect();
        let slots = match semantic {
            Some(semantic) => {
                let mut queues = BTreeMap::new();
                let mut edge_positions = HashMap::new();
                if kind == ShapeKind::Product {
                    for edge in slot_edges {
                        if let SlotEdge::Position {
                            edge_id,
                            product_position,
                        } = edge
                        {
                            if *product_position >= 0 {
                                queues
                                    .entry(*product_position)
                                    .or_insert_with(VecDeque::new);
                                edge_positions.insert(edge_id.clone(), *product_position);
                            }
                        }
                    }
                }
                Slots::ByPosition {
                    input_type_id: semantic.input_type_id,
                    queues,
                    edge_positions,
                }
            }
            None => {
                let mut order = Vec::new();
                let mut queues = HashMap::new();
                if kind == ShapeKind::Product {
                    for edge in slot_edges {
                        if let SlotEdge::Sender { sender, tag } = edge {
                            let key = sender_key(sender.as_deref(), tag);
                            if let std::collections::hash_map::Entry::Vacant(slot) =
                                queues.entry(key.clone())
                            {
                                slot.insert(VecDeque::new());
                                order.push(key);
                            }
                        }
                    }
                }
                Slots::BySender { order, queues }
            }
        };
        Self { kind, tags, slots }
    }

    /// Whether an arriving `tag` belongs to this port at all, independent of
    /// readiness.
    pub(crate) fn accepts(&self, tag: &str) -> bool {
        self.tags.contains(tag)
    }

    /// Offers one arrival and returns the activations it releases: exactly
    /// one for a single or union value, and for a product one per complete
    /// set now available (a backlog can release several).
    pub(crate) fn offer(&mut self, arrival: &TypedArrival) -> Vec<Activation> {
        let kind = self.kind;
        match &mut self.slots {
            Slots::ByPosition {
                input_type_id,
                queues,
                edge_positions,
            } => {
                if kind != ShapeKind::Product {
                    return vec![single(kind, arrival)];
                }
                if arrival.product_position == -1 && arrival.type_id == *input_type_id {
                    return vec![Activation {
                        shape: ShapeKind::Product,
                        whole: true,
                        messages: vec![ActivationMessage::of(arrival)],
                    }];
                }
                let position = arrival
                    .edge_id
                    .as_ref()
                    .and_then(|edge_id| edge_positions.get(edge_id));
                if position != Some(&arrival.product_position) {
                    return Vec::new();
                }
                let Some(queue) = queues.get_mut(&arrival.product_position) else {
                    return Vec::new();
                };
                queue.push_back(ActivationMessage::of(arrival));
                drain(queues.values_mut().collect())
            }
            Slots::BySender { order, queues } => {
                if !self.tags.contains(&arrival.protocol_wire) {
                    return Vec::new();
                }
                if kind != ShapeKind::Product {
                    return vec![single(kind, arrival)];
                }
                let key = sender_key(arrival.from.as_deref(), &arrival.protocol_wire);
                let Some(queue) = queues.get_mut(&key) else {
                    return Vec::new();
                };
                queue.push_back(ActivationMessage::of(arrival));
                let mut ordered: HashMap<&String, &mut VecDeque<ActivationMessage>> =
                    queues.iter_mut().collect();
                drain(order.iter().filter_map(|key| ordered.remove(key)).collect())
            }
        }
    }
}

fn single(kind: ShapeKind, arrival: &TypedArrival) -> Activation {
    Activation {
        shape: kind,
        whole: false,
        messages: vec![ActivationMessage::of(arrival)],
    }
}

fn sender_key(sender: Option<&str>, tag: &str) -> String {
    format!("{}\0{tag}", sender.unwrap_or(""))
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
            shape: ShapeKind::Product,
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
    fn single_and_union_fire_per_matching_message() {
        let mut single = FiringMachine::build(&Shape::single("A.T"), &[], None);
        assert_eq!(single.offer(&offered("s", "A.T")).len(), 1);
        assert_eq!(single.offer(&offered("s", "A.T")).len(), 1);
        assert_eq!(single.offer(&offered("s", "Other")).len(), 0);

        let mut union = FiringMachine::build(
            &Shape::union(vec!["A.T".into(), "B.T".into()]).unwrap(),
            &[],
            None,
        );
        assert_eq!(union.offer(&offered("s", "A.T")).len(), 1);
        let fired = union.offer(&offered("s", "B.T"));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].shape, ShapeKind::Union);
        assert!(union.accepts("B.T"));
        assert!(!union.accepts("C.T"));
    }

    #[test]
    fn equal_typed_product_slots_are_bound_to_their_sender() {
        let unit = "mag.Unit".to_owned();
        let mut product = FiringMachine::build(
            &Shape::product(vec![unit.clone(), unit.clone()]).unwrap(),
            &[
                SlotEdge::Sender {
                    sender: Some("u1".into()),
                    tag: unit.clone(),
                },
                SlotEdge::Sender {
                    sender: Some("u2".into()),
                    tag: unit.clone(),
                },
            ],
            None,
        );
        assert_eq!(
            product.offer(&offered("u1", &unit)).len(),
            0,
            "one slot filled"
        );
        assert_eq!(
            product.offer(&offered("u1", &unit)).len(),
            0,
            "a second value from the same sender queues in its slot"
        );
        let fired = product.offer(&offered("u2", &unit));
        assert_eq!(fired.len(), 1, "one from each sender completes a set");
        assert_eq!(fired[0].shape, ShapeKind::Product);
        assert_eq!(fired[0].messages[0].from.as_deref(), Some("u1"));
        assert_eq!(fired[0].messages[1].from.as_deref(), Some("u2"));
        assert_eq!(
            product.offer(&offered("u2", &unit)).len(),
            1,
            "the leftover u1 value and a second u2 value complete another set"
        );
        assert_eq!(
            product.offer(&offered("u3", &unit)).len(),
            0,
            "a sender without a slot is not an input of this port"
        );
    }

    #[test]
    fn typed_products_fill_compiled_positions_and_fire_whole_values_alone() {
        let pair = json!({"kind":"product","items":[
            {"kind":"named","name":"test.A","arguments":[]},
            {"kind":"named","name":"test.B","arguments":[]}]});
        let mut machine = FiringMachine::build(
            &Shape::product(vec!["in.Pair".into(), "in.Pair".into()]).unwrap(),
            &[
                SlotEdge::Position {
                    edge_id: "edge-a".into(),
                    product_position: 0,
                },
                SlotEdge::Position {
                    edge_id: "edge-b".into(),
                    product_position: 1,
                },
            ],
            Some(SemanticInput {
                input_type_id: "pair-id".into(),
                kind: None,
            }),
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
            Some(SemanticInput {
                input_type_id: "x".into(),
                kind: Some(ShapeKind::Single),
            }),
        );
        let fired = machine.offer(&offered("s", "Other"));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].shape, ShapeKind::Single);
    }
}
