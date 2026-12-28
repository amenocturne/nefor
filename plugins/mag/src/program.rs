//! A compiled workflow, as `plugins/mag/lib/nefor/mag.mag` writes it into an artifact: the
//! graph of a run, what it starts with, and where its result comes from.

use std::sync::Arc;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::types::Type;

/// The initial graph and the workers it can run for items of a list.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Program {
    pub(crate) actors: Vec<Arc<ActorSpec>>,
    pub(crate) routes: Vec<Arc<Route>>,
    pub(crate) operations: Vec<Traversal>,
    /// The values that start the run.
    pub(crate) messages: Vec<InitialMessage>,
    pub(crate) nodes: Vec<LogicalNode>,
    pub(crate) result: ResultBoundary,
}

/// An item enters at `inputs` and leaves by one index node. The worker's
/// actor names are local. Only `on` and `collect` refer to the enclosing graph.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Traversal {
    pub(crate) id: String,
    pub(crate) on: Port,
    pub(crate) collect: Port,
    pub(crate) actors: Vec<Arc<ActorSpec>>,
    pub(crate) routes: Vec<Route>,
    pub(crate) inputs: Vec<BoundaryLeaf>,
    pub(crate) nodes: Vec<LogicalNode>,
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
    /// Only the parameters a factory declares as references follow its actors.
    /// All other parameters, including strings equal to a name, are plain data.
    pub(crate) fn relocate(
        &mut self,
        fields: &[String],
        address: impl Fn(&str) -> String,
    ) -> Result<(), String> {
        for field in fields {
            let slot = self.params[field]
                .as_str()
                .ok_or_else(|| format!("expected actor id in {field}"))?;
            self.params[field] = Value::String(address(slot));
        }
        Ok(())
    }

    pub(crate) fn output(&self, wire: &str) -> Option<&Port> {
        self.outputs.iter().find(|port| port.wire == wire)
    }
}

/// One input or output of the actor `actor`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(from = "StoredPort")]
pub(crate) struct Port {
    pub(crate) actor: String,
    pub(crate) wire: String,
    pub(crate) ty: Type,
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
}

impl Port {
    pub(crate) fn is(&self, actor: &str, wire: &str) -> bool {
        self.actor == actor && self.wire == wire
    }
}

impl From<StoredPort> for Port {
    fn from(port: StoredPort) -> Self {
        let Endpoint::Actor { id } = port.endpoint;
        Self {
            actor: id,
            wire: port.wire,
            ty: Type::with_id(port.r#type, port.type_id),
        }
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

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Route {
    pub(crate) from: Port,
    pub(crate) to: Port,
    pub(crate) transforms: Vec<Transform>,
}

/// One step a value takes on its way from an output to an input.
#[derive(Debug, Clone, Deserialize)]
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
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Alternative {
    pub(crate) owner: Type,
    pub(crate) payload: Type,
    pub(crate) constructor: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Assembly {
    pub(crate) inputs: Vec<Type>,
    pub(crate) output: Type,
    pub(crate) slot: usize,
    /// Tells apart the products assembled on the way to one input.
    pub(crate) path: Vec<i64>,
}

/// A value the run itself sends to an actor.
#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Deserialize)]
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
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ResultBoundary {
    #[serde(rename = "type")]
    pub(crate) ty: Type,
    /// Actor outputs, each with the steps from it to the result.
    pub(crate) leaves: Vec<BoundaryLeaf>,
    /// Results no actor has a part in: steps from `Unit`.
    pub(crate) through: Vec<ResultFlow>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BoundaryLeaf {
    pub(crate) port: Port,
    pub(crate) steps: Vec<Transform>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ResultFlow {
    pub(crate) steps: Vec<Transform>,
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

/// Reads the program in an artifact. Whether it can run is asked by [`crate::check`].
pub(crate) fn read_program(artifact: &Value) -> Result<Program, String> {
    if artifact["format"] != "nefor.mag" {
        return Err("the artifact is not a nefor.mag program envelope".into());
    }
    if artifact["version"] != 6 {
        return Err("the artifact has an unsupported nefor.mag version".into());
    }
    Program::deserialize(&artifact["program"]).map_err(|error| format!("the program: {error}"))
}
