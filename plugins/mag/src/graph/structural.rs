//! The structural nodes, which the runtime runs itself. They carry values
//! into and through a run and do no work of their own: a `source` emits an
//! authored constant, a `host-port` passes on a packet its host fed in or reads
//! out, `workflow-results` passes on a deferred workflow reply, and the
//! `dynamic-*` nodes number, fan out and collect DynamicList streams
//! ([`dynamic`]).
//!
//! Their declarations ship with the runtime (`structural-nodes.json`), so
//! every registry has them and no config declares them.

mod dynamic;

use serde_json::{Map, Value};

use super::run::{Done, Output, Status};

/// The structural nodes' declarations, in the `--nodes` format.
pub(crate) const DECLARATIONS: &str = include_str!("../structural-nodes.json");

const VALUE: &str = "nefor.graph.Value";
const WORKFLOW_RESULT: &str = "nefor.turn.WorkflowResult";

/// A structural node type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Structural {
    Source,
    HostPort,
    WorkflowResults,
    DynamicPublish,
    DynamicEach,
    DynamicIndex,
    DynamicOutput,
    DynamicAll,
}

impl Structural {
    /// The structural node type `factory` names, by name or identity.
    pub(crate) fn of(factory: &str) -> Option<Self> {
        match factory.strip_prefix("nefor.factory.").unwrap_or(factory) {
            "source" => Some(Self::Source),
            "host-port" => Some(Self::HostPort),
            "workflow-results" => Some(Self::WorkflowResults),
            "dynamic-publish" => Some(Self::DynamicPublish),
            "dynamic-each" => Some(Self::DynamicEach),
            "dynamic-index" => Some(Self::DynamicIndex),
            "dynamic-output" => Some(Self::DynamicOutput),
            "dynamic-all" => Some(Self::DynamicAll),
            _ => None,
        }
    }

    /// A node of this type, at its first firing. `operation_collection_seq`
    /// is the collection an operation spawned it for. An error fails the run.
    pub(crate) fn open(
        self,
        id: &str,
        params: &Value,
        operation_collection_seq: Option<u64>,
    ) -> Result<Node, String> {
        Ok(match self {
            Self::Source => Node::Source(params.clone()),
            Self::HostPort => Node::HostPort,
            Self::WorkflowResults => Node::WorkflowResults,
            Self::DynamicPublish => Node::Publish,
            Self::DynamicEach => Node::Each(dynamic::Each::default()),
            Self::DynamicIndex => {
                Node::Index(dynamic::Index::open(id, params, operation_collection_seq)?)
            }
            Self::DynamicOutput => Node::Output(dynamic::Output::default()),
            Self::DynamicAll => Node::All(dynamic::All::open(id, params)?),
        })
    }
}

/// One structural node and what it keeps between firings.
#[derive(Debug)]
pub(crate) enum Node {
    Source(Value),
    HostPort,
    WorkflowResults,
    Publish,
    Each(dynamic::Each),
    Index(dynamic::Index),
    Output(dynamic::Output),
    All(dynamic::All),
}

/// What one firing hands a structural node: the message it delivered and the
/// DynamicList collection its arrival belongs to.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Input<'a> {
    pub(crate) message: Option<&'a Value>,
    pub(crate) collection_seq: Option<u64>,
}

impl Node {
    /// The node's answer to one firing. `next_collection_seq` numbers a
    /// collection the node starts.
    pub(crate) fn fire(
        &mut self,
        id: &str,
        input: Input<'_>,
        next_collection_seq: &mut dyn FnMut() -> u64,
        firing_id: String,
    ) -> Done {
        let (status, outputs) = match self {
            Self::Source(params) => (
                Status::Ok,
                vec![passing(
                    id,
                    VALUE,
                    constant(params),
                    params.get("value_type"),
                )],
            ),
            Self::HostPort => (Status::Ok, vec![passing(id, VALUE, passed(input), None)]),
            Self::WorkflowResults => (
                Status::Ok,
                vec![passing(id, WORKFLOW_RESULT, passed(input), None)],
            ),
            Self::Publish => dynamic::publish(id, input, next_collection_seq),
            Self::Each(each) => each.fire(id, input),
            Self::Index(index) => index.fire(id, input),
            Self::Output(output) => output.fire(id, input, next_collection_seq),
            Self::All(all) => all.fire(id, input),
        };
        Done {
            firing_id: Some(firing_id),
            status,
            outputs: outputs.into_iter().map(Output::new).collect(),
        }
    }
}

fn passing(id: &str, kind: &str, value: Option<Value>, value_type: Option<&Value>) -> Value {
    let mut message = Map::new();
    message.insert("kind".into(), Value::String(kind.to_owned()));
    message.insert("from".into(), Value::String(id.to_owned()));
    if let Some(value) = value {
        message.insert("value".into(), value);
    }
    if let Some(value_type) = value_type {
        message.insert("semantic_type_id".into(), value_type.clone());
    }
    Value::Object(message)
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

fn passed(input: Input<'_>) -> Option<Value> {
    input.message?.get("value").cloned()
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
        let input = Input {
            message: input,
            collection_seq: None,
        };
        Structural::of(factory)
            .unwrap()
            .open(id, params, None)
            .unwrap()
            .fire(id, input, &mut || unreachable!(), firing)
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
