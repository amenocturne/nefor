//! The structural nodes, which this program runs itself. They carry values into
//! and through a run: a `source` says a constant, a `host-port` passes on a packet
//! that the host fed in, or takes one that the host reads, and `workflow-results` passes
//! on the reply of a workflow.
//!
//! They are declared in `structural-nodes.json`, in the format of `--nodes`.

use serde_json::Value;

pub(crate) const DECLARATIONS: &str = include_str!("structural-nodes.json");

#[derive(Debug, Clone, Copy)]
pub(crate) enum Structural {
    Source,
    HostPort,
    WorkflowResults,
}

impl Structural {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "source" => Self::Source,
            "host-port" => Self::HostPort,
            "workflow-results" => Self::WorkflowResults,
            _ => return None,
        })
    }

    /// The wire and the value of the node's answer to one firing, if it gives one.
    pub(crate) fn answer(self, params: &Value, input: &Value) -> Option<(&'static str, Value)> {
        Some(match self {
            Self::Source => ("nefor.graph.Value", constant(params)),
            // `run/routing.rs` has told the host.
            Self::HostPort if params["direction"] == "outcome" => return None,
            Self::HostPort => ("nefor.graph.Value", input.clone()),
            Self::WorkflowResults => ("nefor.turn.WorkflowResult", input.clone()),
        })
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
