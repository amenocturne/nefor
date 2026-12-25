//! The structural nodes, which this program runs itself. They carry values into
//! and through a run: a `source` says a constant, a `host-port` passes on a packet
//! that the host fed in or reads out, `workflow-results` passes on the reply of a
//! workflow, and the `dynamic-*` nodes publish, hand out and collect lists.
//!
//! They are declared in `structural-nodes.json`, in the format of `--nodes`.

mod dynamic;

use serde_json::{json, Value};

use crate::arrival::Payload;

pub(crate) const DECLARATIONS: &str = include_str!("structural-nodes.json");

/// A structural node, with what it keeps between its firings.
#[derive(Debug, Clone)]
pub(crate) enum Structural {
    Source,
    HostPort,
    WorkflowResults,
    DynamicPublish {
        /// How many lists it has published.
        lists: u64,
    },
    DynamicEach,
    DynamicIndex(dynamic::Index),
    DynamicOutput(dynamic::Joining),
    DynamicAll(dynamic::Collected),
}

#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) wire: &'static str,
    pub(crate) payload: Payload,
}

/// What a node got and cannot go on with. The run fails with it.
#[derive(Debug)]
pub(crate) struct Broken {
    kind: &'static str,
    /// What `value` is, in the words of the node.
    field: &'static str,
    value: Option<Value>,
}

impl Broken {
    pub(crate) fn by(self, actor: &str) -> Value {
        let mut broken = json!({"kind": self.kind, "actor": actor});
        if let Some(value) = self.value {
            broken[self.field] = value;
        }
        broken
    }
}

impl Structural {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "source" => Self::Source,
            "host-port" => Self::HostPort,
            "workflow-results" => Self::WorkflowResults,
            "dynamic-publish" => Self::DynamicPublish { lists: 0 },
            "dynamic-each" => Self::DynamicEach,
            "dynamic-index" => Self::DynamicIndex(dynamic::Index::default()),
            "dynamic-output" => Self::DynamicOutput(dynamic::Joining::default()),
            "dynamic-all" => Self::DynamicAll(dynamic::Collected::default()),
            _ => return None,
        })
    }

    /// The node's answer to one firing.
    pub(crate) fn fire(
        &mut self,
        id: &str,
        params: &Value,
        input: Payload,
    ) -> Result<Vec<Output>, Broken> {
        let say = |wire, value| {
            let payload = Payload::of(value);
            Ok(vec![Output { wire, payload }])
        };
        let passed_on = || input.value.clone().unwrap_or_default();
        match self {
            Self::Source => say("nefor.graph.Value", constant(params)),
            Self::HostPort => say("nefor.graph.Value", passed_on()),
            Self::WorkflowResults => say("nefor.turn.WorkflowResult", passed_on()),
            Self::DynamicPublish { lists } => dynamic::publish(id, lists, input),
            Self::DynamicEach => dynamic::each(input),
            Self::DynamicIndex(index) => index.mark(params, input),
            Self::DynamicOutput(joining) => joining.join(input),
            Self::DynamicAll(collected) => collected.collect(params, input),
        }
    }
}

/// The value a source says. It is stored with its type, unless the author wrote it bare.
fn constant(params: &Value) -> Value {
    let value = &params["value"];
    if value.get("type") == params.get("value_type") {
        if let Some(stored) = value.get("value") {
            return stored.clone();
        }
    }
    value.clone()
}
