//! The steps a value takes between an output and what it feeds.

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

use crate::arrival::Arrival;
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

impl Assemblies {
    /// Takes `arrival` through `steps`. `None` when it is an alternative that a
    /// step stops, or has become a part of a product that is not whole yet.
    pub(crate) fn transform(
        &mut self,
        destination: &Destination,
        arrival: Arrival,
        steps: &[Transform],
    ) -> Option<Arrival> {
        steps.iter().try_fold(arrival, |arrival, step| {
            Some(match step {
                Transform::Unit(_) => arrival.with(&Type::primitive(UNIT), None),
                Transform::Pack(Alternative {
                    owner, constructor, ..
                }) => {
                    let named = json!({"constructor": constructor});
                    let packed = with_field(named, "value", arrival.value.as_ref());
                    arrival.with(owner, Some(packed))
                }
                Transform::Unpack(Alternative {
                    payload,
                    constructor,
                    ..
                }) => {
                    if arrival.value()["constructor"] != *constructor {
                        return None;
                    }
                    let unpacked = arrival.value().get("value").cloned();
                    arrival.with(payload, unpacked)
                }
                Transform::Project { output, index, .. } => {
                    let part = arrival.value().get(index).cloned();
                    arrival.with(output, part)
                }
                Transform::Assemble(assembly) => self.assemble(destination, assembly, arrival)?,
                Transform::EmptyNudgeRound { round, .. } => {
                    let nothing = json!({"following": []});
                    let value = with_field(nothing, "feedback", arrival.value.as_ref());
                    arrival.with(round, Some(value))
                }
                Transform::EmptyList(item) => arrival.with(&Type::list_of(item), Some(json!([]))),
            })
        })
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
        let product = parts.iter().map(|part| part.value().clone()).collect();
        let first = parts.into_iter().next()?;
        Some(first.with(&assembly.output, Some(product)))
    }
}

impl Arrival {
    /// The arrival with another value, of the type `ty`.
    fn with(self, ty: &Type, value: Option<Value>) -> Self {
        let constructor = value
            .as_ref()
            .and_then(|value| value["constructor"].as_str())
            .filter(|_| ty.is_adt())
            .and_then(|name| ty.constructor(name));
        let constructor_id = match constructor {
            Some(constructor) => constructor.id.clone(),
            None => ty.id().to_owned(),
        };
        Self {
            constructor_id: Some(constructor_id),
            ty: ty.clone(),
            value,
            ..self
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
