//! Ordered actor routes and anonymous value transformations for one run.
//!
//! Actors remain the only endpoints. A route carries a value from an actor
//! output to an actor input through a list of [`Transform`] steps; product
//! assembly state belongs to the concrete destination and the structural
//! `Assembly.path`, never to a synthetic node. The result boundary turns the
//! values reaching its leaves (or flowing from `Unit`) into settlements.
//!
//! Topology is pure: delivering a routed value and rejecting a tool batch are
//! the [`RouteHost`]'s work, and settlements are returned to the caller.

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Map, Value};

use super::semantic::{self, SemanticError};
use super::value::{
    ArrivalFields, DiscardToken, Observation, ObservationShape, ObservationSlot, TypedArrival,
};

/// Why topology refused or failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(crate) enum TopologyError {
    /// A modification or boundary did not pass validation.
    #[error("{0}")]
    Rejected(String),
    /// A value could not travel a transform.
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Semantic(#[from] SemanticError),
}

fn rejected(message: impl Into<String>) -> TopologyError {
    TopologyError::Rejected(message.into())
}

/// An actor's input or output port.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Port {
    pub(crate) actor: String,
    pub(crate) wire: String,
    pub(crate) r#type: Value,
    pub(crate) type_id: String,
}

impl Port {
    /// Reads `{endpoint: {constructor: "ActorEndpoint", value: {id}}, wire,
    /// type, type_id}`; `None` when any part is missing or empty.
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        let endpoint = value.get("endpoint")?;
        if endpoint.get("constructor")?.as_str()? != "ActorEndpoint" {
            return None;
        }
        let actor = endpoint.get("value")?.get("id")?.as_str()?;
        let wire = value.get("wire")?.as_str()?;
        let r#type = value.get("type").filter(|ty| is_table(ty))?;
        let type_id = value.get("type_id")?.as_str()?;
        if actor.is_empty() || wire.is_empty() {
            return None;
        }
        Some(Self {
            actor: actor.to_owned(),
            wire: wire.to_owned(),
            r#type: r#type.clone(),
            type_id: type_id.to_owned(),
        })
    }

    #[cfg(test)]
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "endpoint": {"constructor": "ActorEndpoint", "value": {"id": self.actor}},
            "wire": self.wire,
            "type": self.r#type,
            "type_id": self.type_id,
        })
    }

    /// The unambiguous key of an actor port: `actor:<id length>:<id>:<wire>`.
    pub(crate) fn address(&self) -> String {
        format!("actor:{}:{}:{}", self.actor.len(), self.actor, self.wire)
    }
}

/// The ports of one actor, as route validation needs them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActorPorts {
    pub(crate) id: String,
    pub(crate) input: Option<Port>,
    pub(crate) outputs: Vec<Port>,
}

impl ActorPorts {
    /// Reads an actor declaration; `None` when its id is missing or empty.
    /// Malformed ports are skipped, so routes naming them do not validate.
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        let id = value.get("id")?.as_str().filter(|id| !id.is_empty())?;
        Some(Self {
            id: id.to_owned(),
            input: value.get("input").and_then(Port::from_json),
            outputs: value
                .get("outputs")
                .and_then(Value::as_array)
                .map(|outputs| outputs.iter().filter_map(Port::from_json).collect())
                .unwrap_or_default(),
        })
    }
}

/// One anonymous value transformation on a route.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Transform {
    /// Drops the value, keeping only that it arrived.
    Unit {
        input: Value,
    },
    /// Selects one component of a product.
    Project {
        input: Value,
        output: Value,
        index: usize,
    },
    /// Wraps the value in a constructor of `owner`.
    Pack {
        owner: Value,
        payload: Value,
        constructor: String,
    },
    /// Unwraps one constructor of `owner`; other constructors stop the value.
    Unpack {
        owner: Value,
        payload: Value,
        constructor: String,
    },
    Assemble(AssembleSpec),
    /// Turns tool feedback into a round with no following messages.
    EmptyNudgeRound {
        feedback: Value,
        round: Value,
    },
    /// Replaces the value with an empty list of `item`.
    EmptyList {
        item: Value,
    },
}

/// Fills one slot of a product assembled at the destination.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AssembleSpec {
    pub(crate) inputs: Vec<Value>,
    /// The structural `Assembly.path`; with the destination it names the cohort.
    pub(crate) path: Vec<Value>,
    pub(crate) output: Value,
    pub(crate) slot: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Route {
    pub(crate) id: String,
    pub(crate) from: Port,
    pub(crate) to: Port,
    pub(crate) transforms: Vec<Transform>,
}

/// A value the runtime injects into an actor input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InitialMessage {
    pub(crate) to: Port,
    pub(crate) transforms: Vec<Transform>,
    pub(crate) semantic_type: Value,
    pub(crate) semantic_type_id: String,
    pub(crate) content: Value,
}

/// An actor output that settles the run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResultLeaf {
    pub(crate) port: Port,
    pub(crate) steps: Vec<Transform>,
}

/// A result computed from `Unit` without any actor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResultFlow {
    pub(crate) steps: Vec<Transform>,
}

/// The run's terminal boundary (`result.from`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResultBoundary {
    pub(crate) r#type: Value,
    pub(crate) type_id: String,
    pub(crate) leaves: Vec<ResultLeaf>,
    pub(crate) through: Vec<ResultFlow>,
}

impl ResultBoundary {
    /// Reads a boundary without semantic checks; `preflight` validates one
    /// against the graph.
    pub(crate) fn from_json(value: &Value) -> Result<Self, TopologyError> {
        let malformed = || rejected("result.from is malformed");
        let r#type = value
            .get("type")
            .filter(|ty| is_table(ty))
            .ok_or_else(malformed)?;
        let type_id = value
            .get("type_id")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?;
        let leaves = dense(value.get("leaves")).ok_or_else(malformed)?;
        let through = dense(value.get("through")).ok_or_else(malformed)?;
        Ok(Self {
            r#type: r#type.clone(),
            type_id: type_id.to_owned(),
            leaves: leaves
                .iter()
                .enumerate()
                .map(|(index, leaf)| {
                    Ok(ResultLeaf {
                        port: leaf
                            .get("port")
                            .and_then(Port::from_json)
                            .ok_or_else(|| rejected("result leaf is malformed"))?,
                        steps: parse_transforms(
                            leaf.get("steps"),
                            &format!("result leaves[{}]", index + 1),
                        )?,
                    })
                })
                .collect::<Result<_, TopologyError>>()?,
            through: through
                .iter()
                .enumerate()
                .map(|(index, flow)| {
                    Ok(ResultFlow {
                        steps: parse_transforms(
                            flow.get("steps"),
                            &format!("result through[{}]", index + 1),
                        )?,
                    })
                })
                .collect::<Result<_, TopologyError>>()?,
        })
    }

    fn has_leaf(&self, actor_id: &str, wire: &str) -> bool {
        self.leaves
            .iter()
            .any(|leaf| leaf.port.actor == actor_id && leaf.port.wire == wire)
    }
}

/// A validated modification, ready to install.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Preflight {
    /// Every route after the modification, existing ones first.
    pub(crate) routes: Vec<Route>,
    /// The modification's initial messages, to send after its actors exist.
    pub(crate) messages: Vec<InitialMessage>,
    pub(crate) result: Option<ResultBoundary>,
}

/// A routed value on its way to an actor input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Delivery {
    pub(crate) actor_id: String,
    pub(crate) port: Port,
    pub(crate) arrival: TypedArrival,
}

/// A value that reached the result boundary.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Settlement {
    /// The leaf actor, or `mag.result` for a flow from `Unit`.
    pub(crate) from: String,
    /// The result payload handed to settlement.
    pub(crate) result: Value,
    /// The transformed arrival when transforms reshaped the value: always for
    /// a flow from `Unit`, and for a leaf only when its steps reshaped it.
    pub(crate) transformed: Option<TypedArrival>,
}

/// What routing needs from its host. `dispatch` may route further values
/// through the topology it is handed before returning, so delivery stays
/// depth-first.
pub(crate) trait RouteHost {
    type Error: From<TopologyError>;

    fn dispatch(&mut self, topology: &mut Topology, delivery: Delivery) -> Result<(), Self::Error>;

    /// Rejects the tool batch an arrival answered, for `reason`.
    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &'static str);
}

#[derive(Debug, Clone, PartialEq)]
struct Pending {
    arrival: TypedArrival,
    remaining: Vec<Transform>,
}

/// The FIFO queues of one destination-owned assembly.
#[derive(Debug, Clone, PartialEq)]
struct Cohort {
    inputs: Vec<Value>,
    output: Value,
    queues: Vec<VecDeque<Pending>>,
}

/// Routes and assembly state captured before installing a modification.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TopologySnapshot {
    routes: Vec<Route>,
    assemblies: HashMap<String, Cohort>,
    initial_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Topology {
    routes: Vec<Route>,
    assemblies: HashMap<String, Cohort>,
    initial_seq: u64,
    result: Option<ResultBoundary>,
}

const UNIT_WIRE: &str = "mag.Unit";

fn unit_type() -> Value {
    json!({"kind": "primitive", "name": "Unit"})
}

fn is_table(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// A list field as the kernel reads it: an array, or an empty object (which
/// is an empty list once decoded). A missing field is not a list.
fn dense(value: Option<&Value>) -> Option<&[Value]> {
    match value? {
        Value::Array(items) => Some(items),
        Value::Object(object) if object.is_empty() => Some(&[]),
        _ => None,
    }
}

/// A list field that may be omitted.
fn optional_list(value: Option<&Value>) -> Option<&[Value]> {
    match value {
        None => Some(&[]),
        present => dense(present),
    }
}

fn non_negative_integer(value: Option<&Value>) -> Option<usize> {
    let value = value?;
    if let Some(integer) = value.as_u64() {
        return usize::try_from(integer).ok();
    }
    let float = value.as_f64()?;
    (float >= 0.0 && float.fract() == 0.0 && float <= usize::MAX as f64).then_some(float as usize)
}

/// A value as Lua's `tostring` renders it in kernel messages and keys.
fn display(value: Option<&Value>) -> String {
    match value {
        None => "nil".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Array(_) | Value::Object(_)) => "table".to_owned(),
    }
}

fn descriptor_id(descriptor: &Value) -> Option<String> {
    semantic::id(descriptor).ok()
}

fn parse_step(step: &Value, label: &str) -> Result<Transform, TopologyError> {
    let Some(object) = step.as_object() else {
        return Err(rejected(format!("{label} has unknown constructor false")));
    };
    let spec = object.get("value");
    let table = |field: &str| {
        spec.and_then(|spec| spec.get(field))
            .filter(|v| is_table(v))
    };
    let text = |field: &str| {
        spec.and_then(|spec| spec.get(field))
            .and_then(Value::as_str)
    };
    let constructor = object.get("constructor");
    match constructor.and_then(Value::as_str) {
        Some("Unit") => match spec.filter(|spec| is_table(spec)) {
            Some(input) => Ok(Transform::Unit {
                input: input.clone(),
            }),
            None => Err(rejected(format!("{label} has invalid Unit input"))),
        },
        Some("Project") => {
            let index = non_negative_integer(spec.and_then(|spec| spec.get("index")));
            match (index, table("input"), table("output")) {
                (Some(index), Some(input), Some(output)) => Ok(Transform::Project {
                    input: input.clone(),
                    output: output.clone(),
                    index,
                }),
                _ => Err(rejected(format!("{label} has invalid projection"))),
            }
        }
        Some(name @ ("Pack" | "Unpack")) => {
            let parts = (table("owner"), table("payload"), text("constructor"));
            let (Some(owner), Some(payload), Some(constructor)) = parts else {
                let what = if name == "Pack" { "pack" } else { "unpack" };
                return Err(rejected(format!("{label} has invalid {what}")));
            };
            let (owner, payload, constructor) =
                (owner.clone(), payload.clone(), constructor.to_owned());
            Ok(if name == "Pack" {
                Transform::Pack {
                    owner,
                    payload,
                    constructor,
                }
            } else {
                Transform::Unpack {
                    owner,
                    payload,
                    constructor,
                }
            })
        }
        Some("Assemble") => {
            let invalid = || rejected(format!("{label} has invalid assembly"));
            let spec = spec.filter(|spec| is_table(spec)).ok_or_else(invalid)?;
            let inputs = dense(spec.get("inputs")).ok_or_else(invalid)?;
            let path = dense(spec.get("path")).ok_or_else(invalid)?;
            let output = table("output").ok_or_else(invalid)?;
            let slot = non_negative_integer(spec.get("slot"))
                .filter(|slot| *slot < inputs.len())
                .ok_or_else(invalid)?;
            Ok(Transform::Assemble(AssembleSpec {
                inputs: inputs.to_vec(),
                path: path.to_vec(),
                output: output.clone(),
                slot,
            }))
        }
        Some("EmptyNudgeRound") => {
            let named = |field: &str, name: &str| {
                table(field).filter(|value| value.get("name").and_then(Value::as_str) == Some(name))
            };
            match (
                named("feedback", "nefor.wire.ToolHandle"),
                named("round", "nefor.turn.Round"),
            ) {
                (Some(feedback), Some(round)) => Ok(Transform::EmptyNudgeRound {
                    feedback: feedback.clone(),
                    round: round.clone(),
                }),
                _ => Err(rejected(format!("{label} has invalid round evidence"))),
            }
        }
        Some("EmptyList") => match spec.filter(|spec| is_table(spec)) {
            Some(item) => Ok(Transform::EmptyList { item: item.clone() }),
            None => Err(rejected(format!("{label} has invalid list item"))),
        },
        _ => Err(rejected(format!(
            "{label} has unknown constructor {}",
            display(constructor)
        ))),
    }
}

/// Reads a transform list without semantic checks.
pub(crate) fn parse_transforms(
    steps: Option<&Value>,
    label: &str,
) -> Result<Vec<Transform>, TopologyError> {
    let steps =
        dense(steps).ok_or_else(|| rejected(format!("{label} transforms must be a dense list")))?;
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| parse_step(step, &format!("{label} transforms[{}]", index + 1)))
        .collect()
}

/// The type a step produces from `current`, or why it cannot take it.
fn check_step(step: &Transform, current: &Value, label: &str) -> Result<Value, TopologyError> {
    let output = match step {
        Transform::Unit { input } => {
            if !semantic::accepts(input, current)? {
                return Err(rejected(format!("{label} has invalid Unit input")));
            }
            unit_type()
        }
        Transform::Project { input, output, .. } => {
            if !semantic::accepts(input, current)? {
                return Err(rejected(format!("{label} has invalid projection")));
            }
            output.clone()
        }
        Transform::Pack {
            owner,
            payload,
            constructor,
        } => {
            if !semantic::accepts(payload, current)? {
                return Err(rejected(format!("{label} has invalid pack")));
            }
            if semantic::constructor(owner, constructor).is_err() {
                return Err(rejected(format!("{label} names an unknown constructor")));
            }
            owner.clone()
        }
        Transform::Unpack {
            owner,
            payload,
            constructor,
        } => {
            if !semantic::accepts(owner, current)? {
                return Err(rejected(format!("{label} has invalid unpack")));
            }
            if semantic::constructor(owner, constructor).is_err() {
                return Err(rejected(format!("{label} names an unknown constructor")));
            }
            payload.clone()
        }
        Transform::Assemble(spec) => {
            let accepted = match spec.inputs.get(spec.slot) {
                Some(input) => semantic::accepts(input, current)?,
                None => false,
            };
            if !accepted {
                return Err(rejected(format!("{label} has invalid assembly")));
            }
            spec.output.clone()
        }
        Transform::EmptyNudgeRound { feedback, round } => {
            if !semantic::accepts(feedback, current)? {
                return Err(rejected(format!("{label} has invalid round evidence")));
            }
            round.clone()
        }
        Transform::EmptyList { item } => json!({"kind": "list", "item": item}),
    };
    if descriptor_id(&output).is_none() {
        return Err(rejected(format!("{label} has invalid semantic evidence")));
    }
    Ok(output)
}

/// Parses and checks each step in turn, returning the steps and the type
/// they produce from `input`.
fn validate_transforms(
    input: &Value,
    steps: Option<&Value>,
    label: &str,
) -> Result<(Vec<Transform>, Value), TopologyError> {
    let steps =
        dense(steps).ok_or_else(|| rejected(format!("{label} transforms must be a dense list")))?;
    let mut current = input.clone();
    let mut parsed = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        let step_label = format!("{label} transforms[{}]", index + 1);
        let step = parse_step(step, &step_label)?;
        current = check_step(&step, &current, &step_label)?;
        parsed.push(step);
    }
    Ok((parsed, current))
}

fn check_transforms(
    input: &Value,
    steps: &[Transform],
    label: &str,
) -> Result<Value, TopologyError> {
    let mut current = input.clone();
    for (index, step) in steps.iter().enumerate() {
        current = check_step(
            step,
            &current,
            &format!("{label} transforms[{}]", index + 1),
        )?;
    }
    Ok(current)
}

fn validate_port(
    port: Option<&Value>,
    actors: &HashMap<String, ActorPorts>,
    label: &str,
    output: bool,
) -> Result<Port, TopologyError> {
    let port = port
        .and_then(Port::from_json)
        .filter(|port| descriptor_id(&port.r#type).as_deref() == Some(port.type_id.as_str()))
        .ok_or_else(|| rejected(format!("{label} is malformed")))?;
    let actor = actors
        .get(&port.actor)
        .ok_or_else(|| rejected(format!("{label} references unknown actor {}", port.actor)))?;
    let declared = if output {
        actor.outputs.iter().collect::<Vec<_>>()
    } else {
        actor.input.iter().collect()
    };
    if declared
        .iter()
        .any(|candidate| candidate.address() == port.address() && candidate.type_id == port.type_id)
    {
        return Ok(port);
    }
    let side = if output { "output" } else { "input" };
    Err(rejected(format!("{label} is not a declared actor {side}")))
}

/// The types reaching each destination, in first-seen order.
#[derive(Default)]
struct InputSources(Vec<(String, Port, Vec<Value>)>);

impl InputSources {
    fn add(&mut self, port: &Port, descriptor: Value) {
        let address = port.address();
        match self.0.iter_mut().find(|(known, _, _)| *known == address) {
            Some((_, _, types)) => types.push(descriptor),
            None => self.0.push((address, port.clone(), vec![descriptor])),
        }
    }

    fn validate(&self) -> Result<(), TopologyError> {
        for (address, port, types) in &self.0 {
            if !semantic::input_covered_by(&port.r#type, types).unwrap_or(false) {
                return Err(rejected(format!(
                    "incomplete actor input coverage at {address}"
                )));
            }
        }
        Ok(())
    }
}

fn validate_value(
    descriptor: &Value,
    value: Option<&Value>,
    label: &str,
    arrival: Option<&TypedArrival>,
) -> Result<(), TopologyError> {
    if arrival.is_some_and(TypedArrival::dynamic_complete) {
        return Ok(());
    }
    match semantic::violation(descriptor, value.unwrap_or(&Value::Null)) {
        Ok(None) => Ok(()),
        _ => Err(TopologyError::Failed(format!(
            "{label} has malformed semantic value"
        ))),
    }
}

/// How a transform step derives the next arrival.
struct Derivation {
    descriptor: Value,
    value: Option<Value>,
    semantic_value: Option<Value>,
    constructor_id: Option<String>,
    /// Keeps the payload's transport fields and the collection sequence.
    preserve: bool,
    observation: Option<Observation>,
    observation_shape: Option<ObservationShape>,
}

impl Derivation {
    fn new(descriptor: Value, preserve: bool) -> Self {
        Self {
            descriptor,
            value: None,
            semantic_value: None,
            constructor_id: None,
            preserve,
            observation: None,
            observation_shape: None,
        }
    }

    fn values(mut self, value: Option<Value>, semantic_value: Option<Value>) -> Self {
        self.value = value;
        self.semantic_value = semantic_value;
        self
    }

    fn observed(
        mut self,
        observation: Option<Observation>,
        shape: Option<ObservationShape>,
    ) -> Self {
        self.observation = observation;
        self.observation_shape = shape;
        self
    }

    fn constructor(mut self, constructor_id: String) -> Self {
        self.constructor_id = Some(constructor_id);
        self
    }
}

const TRANSPORT_FIELDS: [&str; 4] = ["messages", "calls", "dynamic", "output_path"];

fn derived(arrival: &TypedArrival, derivation: Derivation) -> Result<TypedArrival, TopologyError> {
    let wire = arrival.protocol_wire.clone();
    let mut payload = Map::new();
    payload.insert("kind".into(), Value::String(wire.clone()));
    if derivation.preserve {
        for field in TRANSPORT_FIELDS {
            if let Some(value) = arrival.payload_field(field) {
                payload.insert(field.into(), value.clone());
            }
        }
    }
    if let Some(value) = derivation.value {
        payload.insert("value".into(), value);
    }
    if let Some(value) = derivation.semantic_value {
        payload.insert("semantic_value".into(), value);
    }
    let id = descriptor_id(&derivation.descriptor)
        .ok_or_else(|| TopologyError::Failed("transform descriptor has no semantic id".into()))?;
    Ok(TypedArrival::factory(ArrivalFields {
        arrival_id: arrival.arrival_id.clone(),
        from: arrival.from.clone(),
        edge_id: arrival.edge_id.clone(),
        type_id: id.clone(),
        r#type: derivation.descriptor.clone(),
        declared_type_id: Some(id.clone()),
        declared_type: Some(derivation.descriptor),
        constructor_id: Some(derivation.constructor_id.unwrap_or(id)),
        protocol_wire: wire,
        product_position: Some(-1),
        payload: Value::Object(payload),
        observation: derivation.observation,
        observation_shape: derivation.observation_shape,
        control_metadata: arrival.control_metadata.clone(),
        collection_seq: if derivation.preserve {
            arrival.collection_seq
        } else {
            None
        },
        ..ArrivalFields::default()
    }))
}

/// Applies a structural change to the factory's observation in parallel with
/// the live value. Only the observation confers provenance; payload shape
/// (including arbitrary JSON in an assembly's other slots) never does.
fn map_observation(
    arrival: &TypedArrival,
    map: impl FnOnce(Option<&Value>) -> Option<Value>,
) -> Option<Observation> {
    let observation = arrival.observation.as_ref()?;
    Some(observation.with_value(map(observation.value())))
}

fn assembly_key(destination: &str, path: &[Value]) -> String {
    let mut key = format!("{destination}#");
    for part in path {
        key.push_str(&display(Some(part)));
        key.push('.');
    }
    key
}

fn tagged(constructor: &str, value: Option<Value>) -> Value {
    let mut object = Map::new();
    object.insert("constructor".into(), Value::String(constructor.to_owned()));
    if let Some(value) = value {
        object.insert("value".into(), value);
    }
    Value::Object(object)
}

fn constructor_of(value: Option<&Value>) -> Option<&str> {
    value?.as_object()?.get("constructor")?.as_str()
}

/// Only a single selected consumer may reject the original batch. Pack,
/// matching Unpack and empty-nudge wrapping keep the batch; assembly and
/// other reshaping do not transfer it.
fn batch_preserved(steps: &[Transform]) -> bool {
    steps.iter().all(|step| {
        matches!(
            step,
            Transform::Pack { .. } | Transform::Unpack { .. } | Transform::EmptyNudgeRound { .. }
        )
    })
}

fn result_handoff(
    arrival: &TypedArrival,
    kind: Option<Value>,
    constructor_id: Option<String>,
) -> Value {
    let mut result = arrival.payload.as_object().cloned().unwrap_or_default();
    let mut set = |field: &str, value: Option<Value>| match value {
        Some(value) => result.insert(field.into(), value),
        None => result.remove(field),
    };
    set("kind", kind);
    set("semantic_type", Some(arrival.r#type.clone()));
    set(
        "semantic_type_id",
        Some(Value::String(arrival.type_id.clone())),
    );
    set("constructor_id", constructor_id.map(Value::String));
    set(
        "arrival_id",
        Some(Value::String(arrival.arrival_id.clone())),
    );
    Value::Object(result)
}

impl Topology {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// Validates a modification against the installed routes and the given
    /// actors. Every input reached by a route or initial message must be
    /// fully covered by what reaches it.
    pub(crate) fn preflight(
        &self,
        modification: &Value,
        inventory: &[ActorPorts],
    ) -> Result<Preflight, TopologyError> {
        let collections = ["actors", "routes", "messages", "kills", "nodes"]
            .map(|field| optional_list(modification.get(field)));
        let [Some(new_actors), Some(new_routes), Some(new_messages), Some(_), Some(_)] =
            collections
        else {
            return Err(rejected(
                "topology modification collections must be dense lists",
            ));
        };
        if !is_table(modification) {
            return Err(rejected(
                "topology modification collections must be dense lists",
            ));
        }
        let mut actors: HashMap<String, ActorPorts> = inventory
            .iter()
            .map(|actor| (actor.id.clone(), actor.clone()))
            .collect();
        for (index, actor) in new_actors.iter().enumerate() {
            let actor = ActorPorts::from_json(actor)
                .ok_or_else(|| rejected(format!("actors[{}] is malformed", index + 1)))?;
            actors.insert(actor.id.clone(), actor);
        }
        let mut routes = self.routes.clone();
        let mut sources = InputSources::default();
        for (index, route) in routes.iter().enumerate() {
            let transformed = check_transforms(
                &route.from.r#type,
                &route.transforms,
                &format!("existing routes[{}]", index + 1),
            )?;
            sources.add(&route.to, transformed);
        }
        for (index, route) in new_routes.iter().enumerate() {
            let number = index + 1;
            let id = route
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| rejected(format!("routes[{number}] is malformed")))?;
            let from = validate_port(route.get("from"), &actors, "route source", true)?;
            let to = validate_port(route.get("to"), &actors, "route destination", false)?;
            let (transforms, transformed) = validate_transforms(
                &from.r#type,
                route.get("transforms"),
                &format!("routes[{number}]"),
            )?;
            if !semantic::accepts(&to.r#type, &transformed)? {
                return Err(rejected(format!(
                    "routes[{number}] transformed type is incompatible"
                )));
            }
            sources.add(&to, transformed);
            routes.push(Route {
                id: id.to_owned(),
                from,
                to,
                transforms,
            });
        }
        let mut messages = Vec::with_capacity(new_messages.len());
        for (index, message) in new_messages.iter().enumerate() {
            let number = index + 1;
            let to = validate_port(message.get("to"), &actors, "message target", false)?;
            let semantic_type = message
                .get("semantic_type")
                .filter(|_| {
                    let declared = message.get("semantic_type_id").and_then(Value::as_str);
                    message
                        .get("semantic_type")
                        .and_then(descriptor_id)
                        .is_some_and(|id| Some(id.as_str()) == declared)
                })
                .ok_or_else(|| rejected(format!("messages[{number}] is malformed")))?;
            let (transforms, transformed) = validate_transforms(
                semantic_type,
                message.get("transforms"),
                &format!("messages[{number}]"),
            )?;
            if !semantic::accepts(&to.r#type, &transformed)? {
                return Err(rejected(format!(
                    "messages[{number}] transformed type is incompatible"
                )));
            }
            sources.add(&to, transformed);
            messages.push(InitialMessage {
                to,
                transforms,
                semantic_type: semantic_type.clone(),
                semantic_type_id: display(message.get("semantic_type_id")),
                content: message.get("content").cloned().unwrap_or(Value::Null),
            });
        }
        sources.validate()?;
        let result = match modification
            .get("result")
            .and_then(|result| result.get("from"))
        {
            Some(boundary) => Some(Self::preflight_result(boundary, &actors)?),
            None => None,
        };
        Ok(Preflight {
            routes,
            messages,
            result,
        })
    }

    fn preflight_result(
        boundary: &Value,
        actors: &HashMap<String, ActorPorts>,
    ) -> Result<ResultBoundary, TopologyError> {
        let malformed = || rejected("result.from is malformed");
        let r#type = boundary
            .get("type")
            .filter(|ty| is_table(ty))
            .ok_or_else(malformed)?;
        let type_id = boundary
            .get("type_id")
            .and_then(Value::as_str)
            .filter(|id| descriptor_id(r#type).as_deref() == Some(*id))
            .ok_or_else(malformed)?;
        let leaves = dense(boundary.get("leaves")).ok_or_else(malformed)?;
        let through = dense(boundary.get("through")).ok_or_else(malformed)?;
        let mut checked = ResultBoundary {
            r#type: r#type.clone(),
            type_id: type_id.to_owned(),
            leaves: Vec::with_capacity(leaves.len()),
            through: Vec::with_capacity(through.len()),
        };
        for (index, leaf) in leaves.iter().enumerate() {
            let port = validate_port(leaf.get("port"), actors, "result leaf", true)?;
            let (steps, transformed) = validate_transforms(
                &port.r#type,
                leaf.get("steps"),
                &format!("result leaves[{}]", index + 1),
            )?;
            if !semantic::accepts(r#type, &transformed)? {
                return Err(rejected("result leaf transformed type is incompatible"));
            }
            checked.leaves.push(ResultLeaf { port, steps });
        }
        for (index, flow) in through.iter().enumerate() {
            let (steps, transformed) = validate_transforms(
                &unit_type(),
                flow.get("steps"),
                &format!("result through[{}]", index + 1),
            )?;
            if !semantic::accepts(r#type, &transformed)? {
                return Err(rejected("result through transformed type is incompatible"));
            }
            checked.through.push(ResultFlow { steps });
        }
        Ok(checked)
    }

    pub(crate) fn install(&mut self, state: &Preflight) {
        self.routes = state.routes.clone();
    }

    pub(crate) fn snapshot(&self) -> TopologySnapshot {
        TopologySnapshot {
            routes: self.routes.clone(),
            assemblies: self.assemblies.clone(),
            initial_seq: self.initial_seq,
        }
    }

    pub(crate) fn restore(&mut self, snapshot: TopologySnapshot) {
        self.routes = snapshot.routes;
        self.assemblies = snapshot.assemblies;
        self.initial_seq = snapshot.initial_seq;
    }

    pub(crate) fn clear(&mut self) {
        self.routes.clear();
        self.assemblies.clear();
        self.initial_seq = 0;
    }

    /// Passes `arrival` through `transforms` toward `destination`. `None`
    /// means the value stopped: an `Unpack` of another constructor, or an
    /// assembly still waiting for its other slots. The flag says whether the
    /// value was reshaped rather than only re-typed.
    fn transform(
        &mut self,
        destination: &str,
        arrival: TypedArrival,
        transforms: &[Transform],
    ) -> Result<Option<(TypedArrival, bool)>, TopologyError> {
        let mut current = arrival;
        let mut steps = transforms.to_vec();
        let mut index = 0;
        // Dynamic Pack/Unpack changes type evidence, not the stream's values.
        let mut reshaped = false;
        while index < steps.len() {
            let step = steps[index].clone();
            let (raw, semantic_value) = current.payload_values();
            let (raw, semantic_value) = (raw.cloned(), semantic_value.cloned());
            current = match step {
                Transform::Unit { input } => {
                    validate_value(
                        &input,
                        semantic_value.as_ref(),
                        "Unit input",
                        Some(&current),
                    )?;
                    reshaped = reshaped || raw.is_some() || semantic_value.is_some();
                    derived(&current, Derivation::new(unit_type(), false))?
                }
                Transform::Project {
                    input,
                    output,
                    index: position,
                } => {
                    validate_value(
                        &input,
                        semantic_value.as_ref(),
                        "Project input",
                        Some(&current),
                    )?;
                    reshaped = true;
                    let project = |value: Option<&Value>| {
                        value
                            .and_then(Value::as_array)
                            .and_then(|items| items.get(position))
                            .cloned()
                    };
                    let (observation, shape) = match &current.observation_shape {
                        // Selecting an opaque sibling drops the status projection entirely.
                        Some(ObservationShape::Slots(slots)) => {
                            match slots.get(position).and_then(Option::as_ref) {
                                Some(slot) => (
                                    Some(Observation::of(
                                        slot.kind.clone(),
                                        project(
                                            current
                                                .observation
                                                .as_ref()
                                                .and_then(Observation::value),
                                        ),
                                    )),
                                    slot.shape.clone(),
                                ),
                                None => (None, None),
                            }
                        }
                        shape => (map_observation(&current, project), shape.clone()),
                    };
                    derived(
                        &current,
                        Derivation::new(output, true)
                            .values(project(raw.as_ref()), project(semantic_value.as_ref()))
                            .observed(observation, shape),
                    )?
                }
                Transform::Pack {
                    owner, constructor, ..
                } => {
                    let evidence = semantic::constructor(&owner, &constructor)?;
                    if current.dynamic().is_some() {
                        let (observation, shape) = (
                            current.observation.clone(),
                            current.observation_shape.clone(),
                        );
                        derived(
                            &current,
                            Derivation::new(owner, true)
                                .values(raw, semantic_value)
                                .constructor(evidence.id)
                                .observed(observation, shape),
                        )?
                    } else {
                        reshaped = true;
                        let pack =
                            |value: Option<&Value>| Some(tagged(&constructor, value.cloned()));
                        let observation = map_observation(&current, pack);
                        let shape = current
                            .observation_shape
                            .clone()
                            .map(|shape| ObservationShape::Payload(Box::new(shape)));
                        derived(
                            &current,
                            Derivation::new(owner, true)
                                .values(pack(raw.as_ref()), pack(semantic_value.as_ref()))
                                .constructor(evidence.id)
                                .observed(observation, shape),
                        )?
                    }
                }
                Transform::Unpack {
                    owner,
                    payload,
                    constructor,
                } => {
                    if current.dynamic().is_some() {
                        let evidence = semantic::constructor(&owner, &constructor)?;
                        if current.constructor_id.as_deref() != Some(evidence.id.as_str()) {
                            return Ok(None);
                        }
                        let (observation, shape) = (
                            current.observation.clone(),
                            current.observation_shape.clone(),
                        );
                        derived(
                            &current,
                            Derivation::new(payload, true)
                                .values(raw, semantic_value)
                                .constructor(evidence.payload_id)
                                .observed(observation, shape),
                        )?
                    } else {
                        if constructor_of(raw.as_ref()) != Some(constructor.as_str()) {
                            return Ok(None);
                        }
                        if constructor_of(semantic_value.as_ref()) != Some(constructor.as_str()) {
                            return Err(TopologyError::Failed(
                                "Unpack semantic constructor differs from raw value".into(),
                            ));
                        }
                        reshaped = true;
                        let unpack = |value: Option<&Value>| {
                            value
                                .and_then(Value::as_object)
                                .and_then(|object| object.get("value"))
                                .cloned()
                        };
                        let observation = map_observation(&current, unpack);
                        let shape = match &current.observation_shape {
                            Some(ObservationShape::Payload(inner)) => Some(inner.as_ref().clone()),
                            _ => None,
                        };
                        derived(
                            &current,
                            Derivation::new(payload, true)
                                .values(unpack(raw.as_ref()), unpack(semantic_value.as_ref()))
                                .observed(observation, shape),
                        )?
                    }
                }
                Transform::Assemble(spec) => {
                    let remaining = steps[index + 1..].to_vec();
                    let Some((assembled, rest)) =
                        self.assemble(destination, &spec, current, remaining)?
                    else {
                        return Ok(None);
                    };
                    reshaped = true;
                    current = assembled;
                    steps = rest;
                    index = 0;
                    continue;
                }
                Transform::EmptyNudgeRound { round, .. } => {
                    reshaped = true;
                    let wrap = |feedback: Option<&Value>| {
                        let mut object = Map::new();
                        if let Some(feedback) = feedback {
                            object.insert("feedback".into(), feedback.clone());
                        }
                        object.insert("following".into(), json!([]));
                        Some(Value::Object(object))
                    };
                    let observation = map_observation(&current, wrap);
                    derived(
                        &current,
                        Derivation::new(round, true)
                            .values(wrap(raw.as_ref()), wrap(semantic_value.as_ref()))
                            .observed(observation, None),
                    )?
                }
                Transform::EmptyList { item } => {
                    reshaped = true;
                    derived(
                        &current,
                        Derivation::new(json!({"kind": "list", "item": item}), false)
                            .values(Some(json!([])), Some(json!([]))),
                    )?
                }
            };
            index += 1;
        }
        Ok(Some((current, reshaped)))
    }

    /// Files `arrival` into its slot of the destination's assembly and, once
    /// every slot holds a value, pops one from each into the assembled
    /// product. The steps after the product are the first slot's.
    fn assemble(
        &mut self,
        destination: &str,
        spec: &AssembleSpec,
        arrival: TypedArrival,
        remaining: Vec<Transform>,
    ) -> Result<Option<(TypedArrival, Vec<Transform>)>, TopologyError> {
        let cohort = self
            .assemblies
            .entry(assembly_key(destination, &spec.path))
            .or_insert_with(|| Cohort {
                inputs: spec.inputs.clone(),
                output: spec.output.clone(),
                queues: Vec::new(),
            });
        if cohort.queues.len() <= spec.slot {
            cohort.queues.resize_with(spec.slot + 1, VecDeque::new);
        }
        cohort.queues[spec.slot].push_back(Pending { arrival, remaining });
        let ready = (0..cohort.inputs.len()).all(|index| {
            cohort
                .queues
                .get(index)
                .is_some_and(|queue| !queue.is_empty())
        });
        if !ready {
            return Ok(None);
        }
        let entries: Vec<Pending> = (0..cohort.inputs.len())
            .filter_map(|index| cohort.queues[index].pop_front())
            .collect();
        let (inputs, output) = (cohort.inputs.clone(), cohort.output.clone());

        let mut values = Vec::with_capacity(entries.len());
        let mut semantics = Vec::with_capacity(entries.len());
        let mut observed = Vec::with_capacity(entries.len());
        let mut slots = Vec::with_capacity(entries.len());
        let mut observation_kind = None;
        for (index, entry) in entries.iter().enumerate() {
            let input = &entry.arrival;
            let (value, semantic_value) = input.payload_values();
            let value = value.cloned().unwrap_or(Value::Null);
            let semantic_value = semantic_value.cloned().unwrap_or(Value::Null);
            match &input.observation {
                Some(observation) => {
                    observation_kind = observation.kind().cloned();
                    observed.push(observation.value().cloned().unwrap_or(Value::Null));
                    slots.push(Some(ObservationSlot {
                        kind: observation.kind().cloned(),
                        shape: input.observation_shape.clone(),
                    }));
                }
                None => {
                    observed.push(value.clone());
                    slots.push(None);
                }
            }
            validate_value(
                &inputs[index],
                Some(&semantic_value),
                &format!("assembly slot {index}"),
                Some(input),
            )?;
            values.push(value);
            semantics.push(semantic_value);
        }
        let semantics = Value::Array(semantics);
        validate_value(&output, Some(&semantics), "assembly output", None)?;
        let observation =
            observation_kind.map(|kind| Observation::of(Some(kind), Some(Value::Array(observed))));
        let shape = observation.as_ref().map(|_| ObservationShape::Slots(slots));
        let Some(first) = entries.into_iter().next() else {
            return Ok(None);
        };
        let assembled = derived(
            &first.arrival,
            Derivation::new(output, false)
                .values(Some(Value::Array(values)), Some(semantics))
                .observed(observation, shape),
        )?;
        Ok(Some((assembled, first.remaining)))
    }

    /// Sends one initial message: it travels its transforms and, unless it
    /// stops there, is dispatched to its target input.
    pub(crate) fn initial<H: RouteHost>(
        &mut self,
        host: &mut H,
        message: &InitialMessage,
    ) -> Result<(), H::Error> {
        self.initial_seq += 1;
        let arrival = TypedArrival::initial(ArrivalFields {
            arrival_id: format!("initial:{}", self.initial_seq),
            from: Some("mag.control".into()),
            type_id: message.semantic_type_id.clone(),
            r#type: message.semantic_type.clone(),
            declared_type_id: Some(message.semantic_type_id.clone()),
            declared_type: Some(message.semantic_type.clone()),
            constructor_id: Some(message.semantic_type_id.clone()),
            protocol_wire: message.to.wire.clone(),
            product_position: Some(-1),
            payload: message.content.clone(),
            ..ArrivalFields::default()
        });
        let transformed = self.transform(&message.to.address(), arrival, &message.transforms)?;
        if let Some((mut transformed, _)) = transformed {
            transformed.protocol_wire = message.to.wire.clone();
            transformed.declared_type = message.to.r#type.clone();
            transformed.declared_type_id = message.to.type_id.clone();
            host.dispatch(
                self,
                Delivery {
                    actor_id: message.to.actor.clone(),
                    port: message.to.clone(),
                    arrival: transformed,
                },
            )?;
        }
        Ok(())
    }

    /// Routes an actor output along every installed route from
    /// `sender_id`/`wire`, in route order, each delivery depth-first.
    ///
    /// The arrival's tool batch stays rejectable only by a single selected
    /// consumer reached through batch-preserving steps; with no consumer and
    /// no result leaf the host rejects it as `feedback_without_route`.
    /// Private feedback goes only to a single route whose destination it names.
    pub(crate) fn route<H: RouteHost>(
        &mut self,
        host: &mut H,
        sender_id: &str,
        wire: &str,
        mut arrival: TypedArrival,
    ) -> Result<(), H::Error> {
        let mut discard = arrival.transport.discard_tool_batch.take();
        let feedback = arrival.transport.private_feedback.take();
        let raw_constructor = constructor_of(arrival.payload_values().0).map(str::to_owned);
        let dynamic = arrival.dynamic().is_some();
        let selected: Vec<Route> = self
            .routes
            .iter()
            .filter(|route| route.from.actor == sender_id && route.from.wire == wire)
            // Mutually exclusive case routes aren't fanout for this arrival.
            .filter(|route| match (discard, route.transforms.first()) {
                (Some(_), Some(Transform::Unpack { constructor, .. })) => {
                    dynamic || raw_constructor.as_deref() == Some(constructor.as_str())
                }
                _ => true,
            })
            .cloned()
            .collect();
        if self.has_result_leaf(sender_id, wire) || selected.len() > 1 {
            discard = None;
        }
        if let (Some(token), true) = (discard, selected.is_empty()) {
            host.discard_tool_batch(token, "feedback_without_route");
        }
        let single = selected.len() == 1;
        for route in &selected {
            let transformed =
                self.transform(&route.to.address(), arrival.clone(), &route.transforms)?;
            let Some((mut transformed, _)) = transformed else {
                continue;
            };
            if batch_preserved(&route.transforms) {
                transformed.transport.discard_tool_batch = discard;
            }
            if let Some(feedback) = feedback.as_ref() {
                if single && route.to.actor == feedback.destination {
                    transformed.transport.private_feedback = Some(feedback.clone());
                }
            }
            transformed.edge_id = Some(route.id.clone());
            transformed.protocol_wire = route.to.wire.clone();
            transformed.declared_type = route.to.r#type.clone();
            transformed.declared_type_id = route.to.type_id.clone();
            host.dispatch(
                self,
                Delivery {
                    actor_id: route.to.actor.clone(),
                    port: route.to.clone(),
                    arrival: transformed,
                },
            )?;
        }
        Ok(())
    }

    /// The port an actor output is consumed through: an installed route's
    /// source, else a result leaf. Kernel-synthesized status outputs take
    /// their reachability and semantic evidence from here too.
    pub(crate) fn output_port(&self, actor_id: &str, wire: &str) -> Option<&Port> {
        self.consuming_ports()
            .find(|port| port.actor == actor_id && port.wire == wire)
    }

    /// Every output port something in the topology consumes: route sources,
    /// then result leaves.
    pub(crate) fn consuming_ports(&self) -> impl Iterator<Item = &Port> {
        self.routes.iter().map(|route| &route.from).chain(
            self.result
                .iter()
                .flat_map(|result| result.leaves.iter().map(|leaf| &leaf.port)),
        )
    }

    pub(crate) fn has_result_leaf(&self, actor_id: &str, wire: &str) -> bool {
        self.result
            .as_ref()
            .is_some_and(|result| result.has_leaf(actor_id, wire))
    }

    pub(crate) fn set_result(&mut self, boundary: Option<ResultBoundary>) {
        self.result = boundary;
    }

    /// Settles every result leaf `actor_id`/`wire` feeds. An arrival that
    /// stops in a leaf's steps, or is an incomplete DynamicList, settles
    /// nothing. An empty list means the output is not terminal.
    pub(crate) fn observe_result(
        &mut self,
        actor_id: &str,
        wire: &str,
        arrival: &TypedArrival,
    ) -> Result<Vec<Settlement>, TopologyError> {
        let Some(boundary) = self.result.clone() else {
            return Ok(Vec::new());
        };
        let mut settlements = Vec::new();
        for leaf in &boundary.leaves {
            if leaf.port.actor != actor_id || leaf.port.wire != wire {
                continue;
            }
            let Some((transformed, reshaped)) =
                self.transform("result", arrival.clone(), &leaf.steps)?
            else {
                continue;
            };
            if transformed.dynamic().is_some() && !transformed.dynamic_complete() {
                continue;
            }
            let constructor_id = transformed
                .constructor_id
                .clone()
                .unwrap_or_else(|| transformed.type_id.clone());
            settlements.push(Settlement {
                from: actor_id.to_owned(),
                result: result_handoff(&transformed, Some(json!("out")), Some(constructor_id)),
                transformed: reshaped.then_some(transformed),
            });
        }
        Ok(settlements)
    }

    /// Settles the boundary's flows from `Unit`, which need no actor.
    pub(crate) fn bootstrap_result(&mut self) -> Result<Vec<Settlement>, TopologyError> {
        let Some(boundary) = self.result.clone() else {
            return Ok(Vec::new());
        };
        let unit = unit_type();
        let unit_id = semantic::id(&unit)?;
        let mut settlements = Vec::new();
        for (index, flow) in boundary.through.iter().enumerate() {
            let arrival = TypedArrival::initial(ArrivalFields {
                arrival_id: format!("result:{}", index + 1),
                from: Some("mag.control".into()),
                type_id: unit_id.clone(),
                r#type: unit.clone(),
                constructor_id: Some(unit_id.clone()),
                protocol_wire: UNIT_WIRE.into(),
                product_position: Some(-1),
                payload: json!({"kind": UNIT_WIRE}),
                ..ArrivalFields::default()
            });
            let Some((transformed, _)) = self.transform("result", arrival, &flow.steps)? else {
                continue;
            };
            let kind = transformed.payload_field("kind").cloned();
            settlements.push(Settlement {
                from: "mag.result".into(),
                result: result_handoff(&transformed, kind, transformed.constructor_id.clone()),
                transformed: Some(transformed),
            });
        }
        Ok(settlements)
    }
}

/// A template is checked as if applied to an empty program: its own routes
/// and messages must cover the inputs they reach.
impl super::operations::TemplateTopology for Topology {
    fn preflight(&self, modification: &Value) -> Result<(), String> {
        Topology::preflight(&Topology::new(), modification, &[])
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::value::{FeedbackToken, PrivateFeedback};

    fn string() -> Value {
        json!({"kind": "primitive", "name": "String"})
    }

    fn integer() -> Value {
        json!({"kind": "primitive", "name": "Int"})
    }

    fn product(items: &[Value]) -> Value {
        json!({"kind": "product", "items": items})
    }

    fn id(descriptor: &Value) -> String {
        semantic::id(descriptor).unwrap()
    }

    fn port(actor: &str, wire: &str, ty: &Value) -> Value {
        json!({
            "endpoint": {"constructor": "ActorEndpoint", "value": {"id": actor}},
            "wire": wire,
            "type": ty,
            "type_id": id(ty),
        })
    }

    fn actor(id: &str, input: Option<Value>, outputs: Vec<Value>) -> Value {
        let mut actor = json!({"id": id, "outputs": outputs});
        if let Some(input) = input {
            actor["input"] = input;
        }
        actor
    }

    fn step(constructor: &str, value: Value) -> Value {
        json!({"constructor": constructor, "value": value})
    }

    fn assemble(inputs: &[Value], output: &Value, slot: usize, path: Value) -> Value {
        step(
            "Assemble",
            json!({"inputs": inputs, "output": output, "slot": slot, "path": path, "kind": "product"}),
        )
    }

    fn message(to: &Value, ty: &Value, transforms: Value, content: Value) -> InitialMessage {
        InitialMessage {
            to: Port::from_json(to).unwrap(),
            transforms: parse_transforms(Some(&transforms), "message").unwrap(),
            semantic_type: ty.clone(),
            semantic_type_id: id(ty),
            content,
        }
    }

    fn installed(modification: &Value) -> Topology {
        let mut topology = Topology::new();
        let state = topology.preflight(modification, &[]).unwrap();
        topology.install(&state);
        topology
    }

    #[derive(Default)]
    struct Recorder {
        deliveries: Vec<Delivery>,
        discards: Vec<(DiscardToken, &'static str)>,
    }

    impl Recorder {
        fn take(&mut self, actor: &str) -> TypedArrival {
            let index = self
                .deliveries
                .iter()
                .position(|delivery| delivery.actor_id == actor)
                .unwrap();
            self.deliveries.remove(index).arrival
        }

        fn values(&self) -> Vec<Value> {
            self.deliveries
                .iter()
                .map(|delivery| delivery.arrival.payload["value"].clone())
                .collect()
        }
    }

    impl RouteHost for Recorder {
        type Error = TopologyError;

        fn dispatch(&mut self, _: &mut Topology, delivery: Delivery) -> Result<(), TopologyError> {
            self.deliveries.push(delivery);
            Ok(())
        }

        fn discard_tool_batch(&mut self, token: DiscardToken, reason: &'static str) {
            self.discards.push((token, reason));
        }
    }

    fn either() -> Value {
        json!({"kind": "adt", "name": "test.Either", "arguments": [], "constructors": [
            {"name": "Left", "payload": string()},
            {"name": "Right", "payload": integer()}]})
    }

    #[test]
    fn ordered_route_transforms_preserve_fanout_and_branch_isolation() {
        let pair = product(&[string(), integer()]);
        let source_out = port("source", "out", &pair);
        let source_in = port("source", "in", &pair);
        let left_in = port("left", "in", &string());
        let right_in = port("right", "in", &integer());
        let project = |index: usize, output: Value| {
            step(
                "Project",
                json!({"input": pair, "output": output, "index": index}),
            )
        };
        let pack_left = step(
            "Pack",
            json!({"owner": either(), "payload": string(), "constructor": "Left"}),
        );
        let modification = json!({
            "actors": [
                actor("source", Some(source_in.clone()), vec![source_out.clone()]),
                actor("left", Some(left_in.clone()), vec![]),
                actor("right", Some(right_in.clone()), vec![]),
            ],
            "routes": [
                {"id": "left", "from": source_out, "to": left_in, "transforms": [
                    project(0, string()), pack_left,
                    step("Unpack", json!({"owner": either(), "payload": string(), "constructor": "Left"}))]},
                {"id": "wrong-branch", "from": source_out, "to": right_in, "transforms": [
                    project(0, string()), pack_left,
                    step("Unpack", json!({"owner": either(), "payload": integer(), "constructor": "Right"}))]},
                {"id": "right", "from": source_out, "to": right_in, "transforms": [project(1, integer())]},
            ],
            "messages": [], "nodes": [], "kills": [],
        });
        let mut topology = installed(&modification);
        let mut host = Recorder::default();
        topology
            .initial(
                &mut host,
                &message(
                    &source_in,
                    &pair,
                    json!([]),
                    json!({"value": ["x", 7], "semantic_value": ["x", 7]}),
                ),
            )
            .unwrap();
        let source_arrival = host.take("source");
        topology
            .route(&mut host, "source", "out", source_arrival)
            .unwrap();
        let seen: Vec<_> = host
            .deliveries
            .iter()
            .map(|delivery| json!({"id": delivery.actor_id, "value": delivery.arrival.payload["value"]}))
            .collect();
        assert_eq!(
            seen,
            [
                json!({"id": "left", "value": "x"}),
                json!({"id": "right", "value": 7})
            ]
        );
        assert_eq!(host.deliveries[0].arrival.edge_id.as_deref(), Some("left"));
        assert_eq!(host.deliveries[0].arrival.declared_type_id, id(&string()));
    }

    #[test]
    fn destination_owned_assemblies_use_explicit_fifo_slots() {
        let pair = product(&[string(), string()]);
        let dest_in = port("dest", "in", &pair);
        let mut topology = Topology::new();
        let mut host = Recorder::default();
        let mut send = |slot: usize, value: &str, path: Value| {
            let transforms = json!([assemble(&[string(), string()], &pair, slot, path)]);
            topology
                .initial(
                    &mut host,
                    &message(
                        &dest_in,
                        &string(),
                        transforms,
                        json!({"value": value, "semantic_value": value}),
                    ),
                )
                .unwrap();
        };
        send(0, "L1", json!([0]));
        send(0, "L2", json!([0]));
        send(1, "R1", json!([0]));
        send(1, "R2", json!([0]));
        send(1, "B-right", json!([1]));
        send(0, "B-left", json!([1]));
        assert_eq!(
            host.values(),
            [
                json!(["L1", "R1"]),
                json!(["L2", "R2"]),
                json!(["B-left", "B-right"])
            ]
        );
    }

    #[test]
    fn one_producer_can_feed_multiple_equal_typed_slots() {
        let pair = product(&[string(), string()]);
        let source_out = port("source", "out", &string());
        let source_in = port("source", "in", &string());
        let dest_in = port("dest", "in", &pair);
        let modification = json!({
            "actors": [
                actor("source", Some(source_in.clone()), vec![source_out.clone()]),
                actor("dest", Some(dest_in.clone()), vec![]),
            ],
            "messages": [], "nodes": [], "kills": [],
            "routes": [
                {"id": "a", "from": source_out, "to": dest_in,
                 "transforms": [assemble(&[string(), string()], &pair, 0, json!([4]))]},
                {"id": "b", "from": source_out, "to": dest_in,
                 "transforms": [assemble(&[string(), string()], &pair, 1, json!([4]))]},
            ],
        });
        let mut topology = installed(&modification);
        let mut host = Recorder::default();
        topology
            .initial(
                &mut host,
                &message(
                    &source_in,
                    &string(),
                    json!([]),
                    json!({"value": "same", "semantic_value": "same"}),
                ),
            )
            .unwrap();
        let source = host.take("source");
        topology.route(&mut host, "source", "out", source).unwrap();
        assert_eq!(host.values(), [json!(["same", "same"])]);
    }

    #[test]
    fn actor_free_result_boundary_bootstraps_without_output_actor() {
        let list = json!({"kind": "list", "item": string()});
        let boundary = ResultBoundary::from_json(&json!({
            "type": list, "type_id": id(&list), "leaves": [],
            "through": [{"steps": [step("Unit", unit_type()), step("EmptyList", string())]}],
        }))
        .unwrap();
        let mut topology = Topology::new();
        topology.set_result(Some(boundary));
        let settled = topology.bootstrap_result().unwrap();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].from, "mag.result");
        assert_eq!(settled[0].result["value"], json!([]));
        assert_eq!(settled[0].result["kind"], json!("mag.Unit"));
        assert!(settled[0].transformed.is_some());
    }

    fn status_arrival(wire: &str, ty: &Value, value: Option<&str>) -> TypedArrival {
        let mut payload = json!({"kind": wire});
        if let Some(value) = value {
            payload["value"] = json!(value);
        }
        TypedArrival::factory(ArrivalFields {
            arrival_id: "worker:1".into(),
            from: Some("worker".into()),
            edge_id: Some(format!("kernel:worker:{wire}")),
            type_id: id(ty),
            r#type: ty.clone(),
            constructor_id: Some(id(ty)),
            protocol_wire: wire.into(),
            payload,
            ..ArrivalFields::default()
        })
    }

    #[test]
    fn kernel_status_outputs_observe_terminal_boundaries_once() {
        for failure in [false, true] {
            let wire = if failure { "test.Failure" } else { UNIT_WIRE };
            let descriptor = if failure { string() } else { unit_type() };
            let worker_out = port("worker", wire, &descriptor);
            let boundary = json!({"type": descriptor, "type_id": id(&descriptor),
                "leaves": [{"port": worker_out, "steps": []}], "through": []});
            let modification = json!({"actors": [], "routes": [], "messages": [],
                "result": {"from": boundary}});
            let mut topology = Topology::new();
            let inventory =
                [ActorPorts::from_json(&actor("worker", None, vec![worker_out])).unwrap()];
            let state = topology.preflight(&modification, &inventory).unwrap();
            topology.install(&state);
            topology.set_result(state.result.clone());

            assert_eq!(
                topology
                    .output_port("worker", wire)
                    .map(|port| port.type_id.clone()),
                Some(id(&descriptor))
            );
            assert!(topology.has_result_leaf("worker", wire));
            let value = failure.then_some("interrupted");
            let settled = topology
                .observe_result("worker", wire, &status_arrival(wire, &descriptor, value))
                .unwrap();
            assert_eq!(settled.len(), 1, "a status output settles exactly once");
            assert_eq!(settled[0].from, "worker");
            assert_eq!(
                settled[0].result.get("value").and_then(Value::as_str),
                value
            );
            assert_eq!(settled[0].result["kind"], "out");
            assert_eq!(settled[0].result["arrival_id"], "worker:1");
            assert!(
                settled[0].transformed.is_none(),
                "empty steps do not reshape"
            );

            topology.set_result(None);
            let unhandled = status_arrival(wire, &descriptor, failure.then_some("unhandled"));
            assert!(
                topology
                    .observe_result("worker", wire, &unhandled)
                    .unwrap()
                    .is_empty(),
                "without a boundary the output is not terminal"
            );
            assert!(topology.output_port("worker", wire).is_none());
        }
    }

    #[test]
    fn feedback_without_route_rejects_the_tool_batch() {
        let mut topology = Topology::new();
        let mut host = Recorder::default();
        let mut arrival = status_arrival(UNIT_WIRE, &unit_type(), None);
        arrival.transport.discard_tool_batch = Some(DiscardToken(9));
        topology
            .route(&mut host, "worker", UNIT_WIRE, arrival)
            .unwrap();
        assert_eq!(host.discards, [(DiscardToken(9), "feedback_without_route")]);
    }

    #[test]
    fn a_single_consumer_keeps_transport_handles() {
        let out = port("worker", "out", &string());
        let sink_in = port("sink", "in", &string());
        let modification = json!({
            "actors": [actor("worker", None, vec![out.clone()]), actor("sink", Some(sink_in.clone()), vec![])],
            "routes": [{"id": "r", "from": out, "to": sink_in, "transforms": []}],
        });
        let mut topology = installed(&modification);
        let mut host = Recorder::default();
        let mut arrival = status_arrival("out", &string(), Some("v"));
        let feedback = PrivateFeedback {
            token: FeedbackToken(2),
            destination: "sink".into(),
        };
        arrival.transport.discard_tool_batch = Some(DiscardToken(1));
        arrival.transport.private_feedback = Some(feedback.clone());
        topology.route(&mut host, "worker", "out", arrival).unwrap();
        assert!(host.discards.is_empty());
        let delivered = host.take("sink");
        assert_eq!(
            delivered.transport.discard_tool_batch,
            Some(DiscardToken(1))
        );
        assert_eq!(delivered.transport.private_feedback, Some(feedback));
        assert_eq!(delivered.edge_id.as_deref(), Some("r"));
    }

    #[test]
    fn preflight_rejects_with_the_kernel_messages() {
        let out = port("worker", "out", &string());
        let int_in = port("sink", "in", &integer());
        let actors = json!([
            actor("worker", None, vec![out.clone()]),
            actor("sink", Some(int_in.clone()), vec![])
        ]);
        let reject = |modification: Value| {
            Topology::new()
                .preflight(&modification, &[])
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            reject(json!({"routes": {"a": 1}})),
            "topology modification collections must be dense lists"
        );
        assert_eq!(
            reject(json!({"actors": [{"id": ""}]})),
            "actors[1] is malformed"
        );
        assert_eq!(
            reject(
                json!({"actors": actors, "routes": [{"id": "r", "from": port("ghost", "out", &string()), "to": int_in}]})
            ),
            "route source references unknown actor ghost"
        );
        assert_eq!(
            reject(
                json!({"actors": actors, "routes": [{"id": "r", "from": int_in, "to": int_in}]})
            ),
            "route source is not a declared actor output"
        );
        assert_eq!(
            reject(json!({"actors": actors, "routes": [{"id": "r", "from": out, "to": int_in}]})),
            "routes[1] transforms must be a dense list"
        );
        assert_eq!(
            reject(
                json!({"actors": actors, "routes": [{"id": "r", "from": out, "to": int_in, "transforms": []}]})
            ),
            "routes[1] transformed type is incompatible"
        );
        assert_eq!(
            reject(
                json!({"actors": actors, "routes": [{"id": "r", "from": out, "to": int_in,
                "transforms": [step("Bogus", json!({}))]}]})
            ),
            "routes[1] transforms[1] has unknown constructor Bogus"
        );
        assert_eq!(
            reject(
                json!({"actors": actors, "routes": [{"id": "r", "from": out, "to": int_in,
                "transforms": [step("Unit", integer())]}]})
            ),
            "routes[1] transforms[1] has invalid Unit input"
        );
        let pair = product(&[string(), string()]);
        let pair_in = port("pair", "in", &pair);
        assert_eq!(
            reject(
                json!({"actors": [actor("worker", None, vec![out.clone()]), actor("pair", Some(pair_in.clone()), vec![])],
                "routes": [{"id": "r", "from": out, "to": pair_in, "transforms": []}]})
            ),
            format!(
                "incomplete actor input coverage at {}",
                Port::from_json(&pair_in).unwrap().address()
            )
        );
    }

    #[test]
    fn unpack_mismatch_between_raw_and_semantic_values_fails() {
        let out = port("worker", "out", &either());
        let sink_in = port("sink", "in", &string());
        let modification = json!({
            "actors": [actor("worker", None, vec![out.clone()]), actor("sink", Some(sink_in.clone()), vec![])],
            "routes": [{"id": "r", "from": out, "to": sink_in, "transforms": [
                step("Unpack", json!({"owner": either(), "payload": string(), "constructor": "Left"}))]}],
        });
        let mut topology = installed(&modification);
        let mut arrival = status_arrival("out", &either(), None);
        arrival.payload = json!({"value": {"constructor": "Left", "value": "x"},
            "semantic_value": {"constructor": "Right", "value": 1}});
        let error = topology
            .route(&mut Recorder::default(), "worker", "out", arrival)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Unpack semantic constructor differs from raw value"
        );
    }

    #[test]
    fn snapshot_restore_reverts_routes_and_assemblies() {
        let pair = product(&[string(), string()]);
        let dest_in = port("dest", "in", &pair);
        let mut topology = Topology::new();
        let snapshot = topology.snapshot();
        let transforms = json!([assemble(&[string(), string()], &pair, 0, json!([0]))]);
        topology
            .initial(
                &mut Recorder::default(),
                &message(
                    &dest_in,
                    &string(),
                    transforms,
                    json!({"value": "L", "semantic_value": "L"}),
                ),
            )
            .unwrap();
        topology.restore(snapshot);
        assert_eq!(topology, Topology::new());
    }

    /// Ported from `multi_run_test.lua`: only the factory's observation
    /// confers provenance through an assembly and a projection; a slot
    /// without one keeps its live body and gains no observation.
    #[test]
    fn observations_follow_their_slot_through_assemble_and_project() {
        let handle = json!({"kind": "named", "name": "nefor.wire.ToolHandle", "arguments": [],
            "body": {"kind": "primitive", "name": "JsonValue"}});
        let pair = product(&[handle.clone(), handle.clone()]);
        let value = json!({"results": [{"id": "matching", "output": "opaque body"}]});
        let observation = Observation::of(
            Some(json!("tool_result_status")),
            Some(json!({"results": [{"id": "matching", "status": "ok"}]})),
        );
        for position in 0..=2_usize {
            let mut topology = Topology::new();
            let mut assembled = None;
            for slot in 0..=1_usize {
                let mut steps = vec![assemble(
                    &[handle.clone(), handle.clone()],
                    &pair,
                    slot,
                    json!([position]),
                )];
                if position < 2 {
                    steps.push(step(
                        "Project",
                        json!({"input": pair, "output": handle, "index": position}),
                    ));
                }
                let transforms = parse_transforms(Some(&json!(steps)), "test").unwrap();
                let arrival = TypedArrival::factory(ArrivalFields {
                    arrival_id: format!("slot:{slot}"),
                    protocol_wire: "fixture".into(),
                    type_id: id(&handle),
                    r#type: handle.clone(),
                    payload: json!({"value": value}),
                    observation: (slot == 0).then(|| observation.clone()),
                    ..ArrivalFields::default()
                });
                assembled = topology
                    .transform("result", arrival, &transforms)
                    .unwrap()
                    .map(|(arrival, _)| arrival);
            }
            let assembled = assembled.expect("the assembly completes");
            let observed = assembled.observation.as_ref().map(|o| o.value().cloned());
            match position {
                0 => {
                    let observed = observed.flatten().expect("slot 0 keeps its observation");
                    assert_eq!(observed["results"][0]["id"], "matching");
                    assert!(observed["results"][0].get("output").is_none());
                }
                1 => {
                    assert_eq!(observed, None, "no observation is inferred");
                    assert_eq!(
                        assembled.payload["value"]["results"][0]["output"],
                        "opaque body"
                    );
                }
                _ => {
                    let observed = observed.flatten().expect("the product's observation");
                    assert!(observed[0]["results"][0].get("output").is_none());
                    assert_eq!(observed[1]["results"][0]["output"], "opaque body");
                }
            }
        }
    }
}
