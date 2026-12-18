//! The structural nodes, which the runtime runs itself. They carry values
//! into a run and do no work of their own: a `source` emits an authored
//! constant, a `host-port` passes on a packet its host fed in or reads out, and
//! `workflow-results` passes on a deferred workflow reply.
//!
//! Their declarations ship with the runtime (`structural-nodes.json`), so
//! every registry has them and no config declares them.

use serde_json::{Map, Value};

use super::run::{Done, Output, Status};

/// The structural nodes' declarations, in the `--nodes` format.
pub(crate) const DECLARATIONS: &str = include_str!("structural-nodes.json");

const VALUE: &str = "nefor.graph.Value";
const WORKFLOW_RESULT: &str = "nefor.turn.WorkflowResult";

/// A structural node type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Structural {
    Source,
    HostPort,
    WorkflowResults,
}

impl Structural {
    /// The structural node type `factory` names, by name or identity.
    pub(crate) fn of(factory: &str) -> Option<Self> {
        match factory.strip_prefix("nefor.factory.").unwrap_or(factory) {
            "source" => Some(Self::Source),
            "host-port" => Some(Self::HostPort),
            "workflow-results" => Some(Self::WorkflowResults),
            _ => None,
        }
    }

    /// The node's answer to one firing. `input` is the message the firing
    /// delivered.
    pub(crate) fn answer(
        self,
        id: &str,
        params: &Value,
        input: Option<&Value>,
        firing_id: String,
    ) -> Done {
        let (kind, value, value_type) = match self {
            Self::Source => (VALUE, constant(params), params.get("value_type")),
            Self::HostPort => (VALUE, passed(input), None),
            Self::WorkflowResults => (WORKFLOW_RESULT, passed(input), None),
        };
        let mut message = Map::new();
        message.insert("kind".into(), Value::String(kind.to_owned()));
        message.insert("from".into(), Value::String(id.to_owned()));
        if let Some(value) = value {
            message.insert("value".into(), value);
        }
        if let Some(value_type) = value_type {
            message.insert("semantic_type_id".into(), value_type.clone());
        }
        Done {
            firing_id: Some(firing_id),
            status: Status::Ok,
            outputs: vec![Output::new(Value::Object(message))],
        }
    }
}

/// A source's authored value, unwrapped when it is stored with its type.
fn constant(params: &Value) -> Option<Value> {
    let value = params.get("value")?;
    match value {
        Value::Object(stored)
            if stored.get("type") == params.get("value_type") && stored.contains_key("value") =>
        {
            stored.get("value").cloned()
        }
        value => Some(value.clone()),
    }
}

fn passed(input: Option<&Value>) -> Option<Value> {
    input?.get("value").cloned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn answer(
        id: &str,
        factory: &str,
        params: &Value,
        input: Option<&Value>,
        firing: String,
    ) -> Done {
        Structural::of(factory)
            .unwrap()
            .answer(id, params, input, firing)
    }

    fn output(done: Done) -> Value {
        assert_eq!(done.status, Status::Ok);
        assert_eq!(done.firing_id.as_deref(), Some("firing:1"));
        let [output] = <[Output; 1]>::try_from(done.outputs).unwrap();
        output.message
    }

    #[test]
    fn a_source_emits_its_constant_with_its_type() {
        let params = json!({"value": "hello", "value_type": "sha256:t"});
        let done = answer(
            "seed",
            "nefor.factory.source",
            &params,
            None,
            "firing:1".into(),
        );
        assert_eq!(
            output(done),
            json!({"kind": "nefor.graph.Value", "from": "seed", "value": "hello",
                "semantic_type_id": "sha256:t"})
        );
    }

    #[test]
    fn a_source_unwraps_a_value_stored_with_its_type() {
        let params =
            json!({"value": {"type": "sha256:t", "value": [1, 2]}, "value_type": "sha256:t"});
        let done = answer("seed", "source", &params, None, "firing:1".into());
        assert_eq!(output(done)["value"], json!([1, 2]));
        let other = json!({"value": {"type": "sha256:u", "value": 1}, "value_type": "sha256:t"});
        let done = answer("seed", "source", &other, None, "firing:1".into());
        assert_eq!(
            output(done)["value"],
            json!({"type": "sha256:u", "value": 1})
        );
    }

    #[test]
    fn ports_and_workflow_results_pass_their_input_on() {
        let packet = json!({"kind": "nefor.graph.Value", "value": [1, "x"]});
        let done = answer(
            "ask",
            "nefor.factory.host-port",
            &json!({"name": "question", "direction": "input"}),
            Some(&packet),
            "firing:1".into(),
        );
        assert_eq!(
            output(done),
            json!({"kind": "nefor.graph.Value", "from": "ask", "value": [1, "x"]})
        );
        let reply = json!({"kind": "nefor.turn.WorkflowResult", "value": {"run_id": "r"}});
        let done = answer(
            "results",
            "workflow-results",
            &json!({}),
            Some(&reply),
            "firing:1".into(),
        );
        assert_eq!(
            output(done),
            json!({"kind": "nefor.turn.WorkflowResult", "from": "results",
                "value": {"run_id": "r"}})
        );
    }
}
