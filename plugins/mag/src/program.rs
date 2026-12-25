//! A compiled workflow, as `mag/lib/nefor/mag.mag` and `graph.mag` write it into
//! an artifact: the graph a run starts with, where its result comes from, and
//! what it adds each time one of its operations is triggered.

use std::collections::HashMap;
use std::sync::Arc;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::types::Type;

/// What a run starts with. Actors can change only before the run does.
#[derive(Debug, Clone)]
pub(crate) struct Program {
    pub(crate) initial: Modification,
    pub(crate) result: Arc<ResultBoundary>,
    pub(crate) operations: Vec<Arc<Operation>>,
}

/// A change of a run's graph.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Modification {
    pub(crate) actors: Vec<Arc<ActorSpec>>,
    pub(crate) routes: Vec<Arc<Route>>,
    pub(crate) messages: Vec<InitialMessage>,
    pub(crate) nodes: Vec<LogicalNode>,
    pub(crate) kills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ActorSpec {
    #[serde(skip_serializing)]
    pub(crate) id: String,
    pub(crate) factory: String,
    pub(crate) type_arguments: Vec<Type>,
    #[serde(deserialize_with = "unpacked")]
    pub(crate) params: Value,
    pub(crate) input: Port,
    pub(crate) outputs: Vec<Port>,
}

impl ActorSpec {
    pub(crate) fn output(&self, wire: &str) -> Option<&Port> {
        self.outputs.iter().find(|port| port.wire == wire)
    }
}

/// One input or output of the actor `actor`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "StoredPort")]
pub(crate) struct Port {
    pub(crate) actor: String,
    pub(crate) wire: String,
    pub(crate) ty: Type,
}

/// A port of an operation's template, before its actor has an id.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "StoredPort")]
pub(crate) struct TemplatePort {
    pub(crate) actor: ActorRef,
    pub(crate) wire: String,
    pub(crate) ty: Type,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ActorRef {
    /// The actor the template makes in this slot.
    Slot(String),
    /// An actor the run started with.
    Existing(String),
}

#[derive(Deserialize)]
struct StoredPort {
    endpoint: Endpoint,
    r#type: Value,
    type_id: String,
    wire: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "constructor", content = "value")]
enum Endpoint {
    #[serde(rename = "ActorEndpoint")]
    Actor { id: String },
    #[serde(rename = "LocalActorRef")]
    Slot { slot: String },
    #[serde(rename = "ExistingActorRef")]
    Existing { id: String },
}

impl TryFrom<StoredPort> for Port {
    type Error = &'static str;

    fn try_from(port: StoredPort) -> Result<Self, Self::Error> {
        let Endpoint::Actor { id } = port.endpoint else {
            return Err("a port of a graph names its actor by id");
        };
        Ok(Self {
            actor: id,
            wire: port.wire,
            ty: Type::with_id(port.r#type, port.type_id),
        })
    }
}

impl Serialize for Port {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let endpoint = Endpoint::Actor {
            id: self.actor.clone(),
        };
        let mut port = serializer.serialize_struct("Port", 4)?;
        port.serialize_field("endpoint", &endpoint)?;
        port.serialize_field("type", &self.ty)?;
        port.serialize_field("type_id", self.ty.id())?;
        port.serialize_field("wire", &self.wire)?;
        port.end()
    }
}

impl TryFrom<StoredPort> for TemplatePort {
    type Error = &'static str;

    fn try_from(port: StoredPort) -> Result<Self, Self::Error> {
        let actor = match port.endpoint {
            Endpoint::Slot { slot } => ActorRef::Slot(slot),
            Endpoint::Existing { id } => ActorRef::Existing(id),
            Endpoint::Actor { .. } => {
                return Err("a port of a template names a slot or an actor that exists")
            }
        };
        Ok(Self {
            actor,
            wire: port.wire,
            ty: Type::with_id(port.r#type, port.type_id),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Route {
    pub(crate) from: Port,
    pub(crate) to: Port,
    pub(crate) transforms: Vec<Transform>,
}

/// One step a value takes on its way from an output to an input.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "constructor", content = "value")]
pub(crate) enum Transform {
    /// Keeps only that the value came.
    Unit(Type),
    /// Takes one part of a product.
    Project {
        input: Type,
        output: Type,
        index: usize,
    },
    /// Wraps the value in a constructor of an ADT.
    Pack(Alternative),
    /// Lets through what this constructor wraps, and stops any other.
    Unpack(Alternative),
    /// Waits, in one slot of a product, for the values of the others.
    Assemble(Assembly),
    EmptyList(Type),
    /// Makes tool results the round of a turn that nothing followed.
    EmptyNudgeRound {
        feedback: Type,
        round: Type,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Alternative {
    pub(crate) owner: Type,
    pub(crate) payload: Type,
    pub(crate) constructor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Assembly {
    pub(crate) inputs: Vec<Type>,
    pub(crate) output: Type,
    pub(crate) slot: usize,
    /// Tells apart the products assembled on the way to one input.
    pub(crate) path: Vec<i64>,
}

/// A value the run itself sends to an actor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InitialMessage {
    pub(crate) to: Port,
    pub(crate) transforms: Vec<Transform>,
    #[serde(rename = "semantic_type")]
    pub(crate) ty: Type,
    #[serde(deserialize_with = "unpacked")]
    pub(crate) content: MessageContent,
}

impl InitialMessage {
    /// A value of the type the port has.
    pub(crate) fn plain(to: Port, value: Value) -> Self {
        Self {
            ty: to.ty.clone(),
            to,
            transforms: Vec::new(),
            content: MessageContent { value },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MessageContent {
    pub(crate) value: Value,
}

/// The actors behind one name in the workflow, for whoever shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LogicalNode {
    pub(crate) path: Vec<String>,
    pub(crate) members: Vec<String>,
}

/// Where the result of a run comes from.
#[derive(Debug, Deserialize)]
pub(crate) struct ResultBoundary {
    #[serde(rename = "type")]
    pub(crate) ty: Type,
    /// Actor outputs, each with the steps from it to the result.
    pub(crate) leaves: Vec<ResultLeaf>,
    /// Results no actor has a part in: steps from `Unit`.
    pub(crate) through: Vec<ResultFlow>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ResultLeaf {
    pub(crate) port: Port,
    pub(crate) steps: Vec<Transform>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ResultFlow {
    pub(crate) steps: Vec<Transform>,
}

/// Adds the actors of a template each time the output `on` has a value.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Operation {
    pub(crate) id: String,
    pub(crate) on: Port,
    pub(crate) captures: HashMap<String, Capture>,
    pub(crate) expressions: Vec<Expression>,
    pub(crate) template: Template,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Capture {
    #[serde(deserialize_with = "unpacked")]
    pub(crate) value: Value,
}

/// A value computed when an operation is triggered. It names others by their ids,
/// and those come before it.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "constructor", content = "value")]
pub(crate) enum Expression {
    Trigger {
        id: String,
        result_type: String,
    },
    Capture {
        id: String,
        result_type: String,
        capture: String,
    },
    Field {
        id: String,
        result_type: String,
        record: String,
        field: String,
    },
    IntToDecimalString {
        id: String,
        result_type: String,
        value: String,
    },
    ConcatStrings {
        id: String,
        result_type: String,
        values: Vec<String>,
    },
}

impl Expression {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Trigger { id, .. }
            | Self::Capture { id, .. }
            | Self::Field { id, .. }
            | Self::IntToDecimalString { id, .. }
            | Self::ConcatStrings { id, .. } => id,
        }
    }

    pub(crate) fn result_type(&self) -> &str {
        match self {
            Self::Trigger { result_type, .. }
            | Self::Capture { result_type, .. }
            | Self::Field { result_type, .. }
            | Self::IntToDecimalString { result_type, .. }
            | Self::ConcatStrings { result_type, .. } => result_type,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Template {
    pub(crate) actors: Vec<TemplateActor>,
    pub(crate) routes: Vec<TemplateRoute>,
    pub(crate) messages: Vec<TemplateMessage>,
    pub(crate) nodes: Vec<TemplateNode>,
    #[serde(rename = "actor_reference_relocations")]
    pub(crate) relocations: Vec<Relocation>,
}

/// An actor to be. `id`, and the values of `parameter_bindings`, are ids of expressions.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TemplateActor {
    pub(crate) slot: String,
    pub(crate) id: String,
    pub(crate) factory: String,
    pub(crate) type_arguments: Vec<Type>,
    #[serde(deserialize_with = "unpacked")]
    pub(crate) params: Value,
    pub(crate) input: TemplatePort,
    pub(crate) outputs: Vec<TemplatePort>,
    pub(crate) parameter_bindings: Vec<ParameterBinding>,
}

/// Puts the value of an expression in place of a scalar in the actor's params.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ParameterBinding {
    pub(crate) path: Vec<String>,
    pub(crate) value: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TemplateRoute {
    pub(crate) from: TemplatePort,
    pub(crate) to: TemplatePort,
    pub(crate) transforms: Vec<Transform>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TemplateMessage {
    pub(crate) to: TemplatePort,
    pub(crate) transforms: Vec<Transform>,
    #[serde(rename = "semantic_type")]
    pub(crate) ty: Type,
    pub(crate) content: TemplatePayload,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "constructor", content = "value")]
pub(crate) enum TemplatePayload {
    Static(#[serde(deserialize_with = "unpacked")] MessageContent),
    Expression(String),
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TemplateNode {
    pub(crate) path: Vec<PathSegment>,
    pub(crate) members: Vec<SlotRef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "constructor", content = "value")]
pub(crate) enum PathSegment {
    /// The path of the node whose output triggered the operation.
    #[serde(rename = "TriggerPathSegment")]
    Trigger {},
    #[serde(rename = "FixedPathSegment")]
    Fixed { value: String },
    /// The value of an expression.
    #[serde(rename = "BoundPathSegment")]
    Bound { value: String },
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct SlotRef {
    pub(crate) slot: String,
}

/// A param that names actors of the template by slot, and has their ids once they are made.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Relocation {
    pub(crate) actor: SlotRef,
    pub(crate) path: Vec<String>,
    pub(crate) shape: RelocationShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RelocationShape {
    ActorId,
    ActorIdList,
}

/// The value inside the wrapper the compiler puts around one whose type the
/// artifact does not say.
fn unpacked<'de, D: Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<T, D::Error> {
    #[derive(Deserialize)]
    struct Packed<T> {
        value: T,
    }
    Packed::deserialize(input).map(|packed| packed.value)
}

/// Reads the program in an artifact. What the program means is checked by
/// [`crate::check`].
pub(crate) fn read_program(artifact: &Value) -> Result<Program, String> {
    let program = envelope(artifact, "program", "mag.execute")?;
    let initial = &program["initial"];
    Ok(Program {
        initial: read(initial, "mag.execute program initial")?,
        result: Arc::new(read(
            &initial["result"]["from"],
            "mag.execute program initial.result.from",
        )?),
        operations: read(&program["operations"], "mag.execute program.operations")?,
    })
}

/// Reads the change of a graph in an artifact.
pub(crate) fn read_delta(artifact: &Value) -> Result<Modification, String> {
    let delta = envelope(artifact, "delta", "mag.apply")?;
    if delta.get("result").is_some() {
        return Err("a delta cannot define or replace the result boundary".into());
    }
    read(delta, "mag.apply delta")
}

fn envelope<'a>(artifact: &'a Value, kind: &str, request: &str) -> Result<&'a Value, String> {
    if artifact["format"] != "nefor.mag" {
        return Err(format!("{request} artifact has an unsupported format"));
    }
    if artifact["version"] != 4 {
        return Err(format!(
            "{request} artifact has an unsupported nefor.mag version"
        ));
    }
    if artifact["kind"] != kind {
        return Err(format!("{request} requires a nefor.mag {kind} envelope"));
    }
    Ok(&artifact[kind])
}

fn read<'a, T: Deserialize<'a>>(value: &'a Value, what: &str) -> Result<T, String> {
    T::deserialize(value).map_err(|error| format!("{what}: {error}"))
}
