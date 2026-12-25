//! The steps a value takes between an output and what it feeds.

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

use crate::arrival::{Arrival, Payload};
use crate::program::{Alternative, Assembly, Port, Transform};
use crate::types::Type;

const UNIT: &str = "Unit";

/// The type `steps` make of `ty`.
pub(crate) fn transformed_type(ty: &Type, steps: &[Transform]) -> Result<Type, String> {
    steps.iter().try_fold(ty.clone(), |current, step| {
        let (takes, makes) = match step {
            Transform::Unit(input) => (Some(input), Type::primitive(UNIT)),
            Transform::Project { input, output, .. } => (Some(input), output.clone()),
            Transform::Pack(Alternative { owner, payload, .. }) => (Some(payload), owner.clone()),
            Transform::Unpack(Alternative { owner, payload, .. }) => (Some(owner), payload.clone()),
            Transform::Assemble(assembly) => {
                (assembly.inputs.get(assembly.slot), assembly.output.clone())
            }
            Transform::EmptyNudgeRound { feedback, round } => (Some(feedback), round.clone()),
            Transform::EmptyList(item) => return Ok(Type::list_of(item)),
        };
        if let Transform::Pack(step) | Transform::Unpack(step) = step {
            if !step.owner.has_constructor(&step.constructor) {
                return Err(format!("names an unknown constructor {}", step.constructor));
            }
        }
        if takes == Some(&current) {
            Ok(makes)
        } else {
            Err(format!("cannot take a value of type {}", current.json()))
        }
    })
}

/// What a value feeds: an input of an actor, or the result of the run.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Destination {
    Input { actor: String, wire: String },
    Result,
}

impl Destination {
    pub(crate) fn input(port: &Port) -> Self {
        Self::Input {
            actor: port.actor.clone(),
            wire: port.wire.clone(),
        }
    }
}

/// The products of a run that still wait for some of their parts. Each slot is a
/// queue: a second value for one slot belongs to the next product.
#[derive(Debug, Default)]
pub(crate) struct Assemblies(HashMap<(Destination, Vec<i64>), Vec<VecDeque<Arrival>>>);

pub(crate) struct Transformed {
    pub(crate) arrival: Arrival,
    /// Whether the value is another one now, and not just of another type.
    pub(crate) reshaped: bool,
}

impl Assemblies {
    /// Takes `arrival` through `steps`. `None` when it is an alternative that a
    /// step stops, or has become a part of a product that is not whole yet.
    pub(crate) fn transform(
        &mut self,
        destination: &Destination,
        mut arrival: Arrival,
        steps: &[Transform],
    ) -> Option<Transformed> {
        let mut reshaped = false;
        for step in steps {
            // An item of a stream stands for its whole list, so a step around the
            // list changes the type of the item and leaves its value as it is.
            let streams = arrival.payload.stream.is_some();
            arrival = match step {
                Transform::Unit(_) => {
                    reshaped |= arrival.payload.value.is_some();
                    arrival.of_type(Type::primitive(UNIT), Payload::default())
                }
                Transform::Pack(Alternative {
                    owner, constructor, ..
                }) => {
                    let payload = if streams {
                        arrival.payload.clone()
                    } else {
                        reshaped = true;
                        arrival.payload.map(|value| {
                            Some(with_field(
                                json!({"constructor": constructor}),
                                "value",
                                value,
                            ))
                        })
                    };
                    let id = owner.constructor(constructor)?.id.clone();
                    let mut packed = arrival.of_type(owner.clone(), payload);
                    packed.constructor_id = Some(id);
                    packed
                }
                Transform::Unpack(Alternative {
                    owner,
                    payload: ty,
                    constructor,
                }) => {
                    let is_it = if streams {
                        let packed = owner.constructor(constructor)?;
                        arrival.constructor_id.as_ref() == Some(&packed.id)
                    } else {
                        arrival.payload.typed_value()["constructor"] == *constructor
                    };
                    if !is_it {
                        return None;
                    }
                    let payload = if streams {
                        arrival.payload.clone()
                    } else {
                        reshaped = true;
                        arrival.payload.map(|value| value?.get("value").cloned())
                    };
                    arrival.of_type(ty.clone(), payload)
                }
                Transform::Project { output, index, .. } => {
                    reshaped = true;
                    let payload = arrival.payload.map(|value| value?.get(index).cloned());
                    arrival.of_type(output.clone(), payload)
                }
                Transform::Assemble(assembly) => {
                    reshaped = true;
                    self.assemble(destination, assembly, arrival)?
                }
                Transform::EmptyNudgeRound { round, .. } => {
                    reshaped = true;
                    let payload = arrival.payload.map(|feedback| {
                        Some(with_field(json!({"following": []}), "feedback", feedback))
                    });
                    arrival.of_type(round.clone(), payload)
                }
                Transform::EmptyList(item) => {
                    reshaped = true;
                    let payload = Payload::default().map(|_| Some(json!([])));
                    arrival.of_type(Type::list_of(item), payload)
                }
            };
        }
        Some(Transformed { arrival, reshaped })
    }

    /// Puts `arrival` in its slot. Once every slot has a value, the product of the
    /// first ones, which goes on as the arrival in the first slot.
    fn assemble(
        &mut self,
        destination: &Destination,
        assembly: &Assembly,
        arrival: Arrival,
    ) -> Option<Arrival> {
        let key = (destination.clone(), assembly.path.clone());
        let slots = self
            .0
            .entry(key)
            .or_insert_with(|| vec![VecDeque::new(); assembly.inputs.len()]);
        slots.get_mut(assembly.slot)?.push_back(arrival);
        if slots.iter().any(VecDeque::is_empty) {
            return None;
        }
        let parts: Vec<Arrival> = slots.iter_mut().filter_map(VecDeque::pop_front).collect();
        let values = parts.iter().map(|part| part.payload.value.clone());
        let semantics = parts.iter().map(|part| part.payload.typed_value().clone());
        let payload = Payload {
            value: Some(values.map(Option::unwrap_or_default).collect()),
            semantic: Some(semantics.collect()),
            ..Payload::default()
        };
        let first = parts.into_iter().next()?;
        Some(first.of_type(assembly.output.clone(), payload))
    }
}

impl Arrival {
    fn of_type(self, ty: Type, payload: Payload) -> Self {
        let constructor = payload.typed_value()["constructor"]
            .as_str()
            .filter(|_| ty.is_adt())
            .and_then(|name| ty.constructor(name));
        Self {
            constructor_id: Some(match constructor {
                Some(constructor) => constructor.id.clone(),
                None => ty.id().to_owned(),
            }),
            ty,
            payload,
            ..self
        }
    }
}

impl Payload {
    /// The payload with another value, in the same place of its stream.
    fn map(&self, change: impl Fn(Option<&Value>) -> Option<Value>) -> Self {
        Self {
            value: change(self.value.as_ref()),
            semantic: change(self.semantic.as_ref().or(self.value.as_ref())),
            stream: self.stream.clone(),
        }
    }
}

/// `object`, with the field when there is a value for it: a `Unit` has none.
fn with_field(mut object: Value, field: &str, value: Option<&Value>) -> Value {
    if let Some(value) = value {
        object[field] = value.clone();
    }
    object
}
