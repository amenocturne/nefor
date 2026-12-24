//! The config publishes these messages and returns answers to open firings.
use super::{Activate, Lifecycle, Map, Output, Run, RunError, RunEvent, RunHooks, Status, Value};
use serde_json::json;

pub(super) fn send(
    hooks: &RunHooks,
    kind: &str,
    id: &str,
    firing: &str,
    params: Value,
    activation: Activate<'_>,
) {
    let input = match activation {
        Activate::Resume(message) => message.clone(),
        Activate::Fire(fire) => {
            let value = |m: &super::super::firing::ActivationMessage| {
                m.arrival.payload_values().1.cloned().unwrap_or(Value::Null)
            };
            match fire.activation.messages.as_slice() {
                [one] => value(one),
                messages => Value::Array(messages.iter().map(value).collect()),
            }
        }
    };
    (hooks.send)(Map::from_iter([
        ("kind".into(), json!(kind)),
        ("node_id".into(), json!(id)),
        ("firing_id".into(), json!(firing)),
        ("params".into(), params),
        ("input".into(), input),
        ("context".into(), Value::Object(hooks.context.clone())),
    ]));
}

pub(super) fn cancel(hooks: &RunHooks, id: &str, reason: &str) {
    (hooks.send)(Map::from_iter([
        ("kind".into(), json!("graph.node.cancel")),
        ("node_id".into(), json!(id)),
        ("reason".into(), json!(reason)),
    ]));
}

fn output(body: &Map<String, Value>) -> Result<Output, &str> {
    // The run, node and firing have already matched. Only one result may follow.
    if body.len() != 5 || body.get("kind").and_then(Value::as_str) != Some("graph.node.done") {
        return Err(
            "expected graph.node.done with run_id, node_id, firing_id and only output or error",
        );
    }
    match (body.get("output"), body.get("error")) {
        (None, Some(Value::String(error))) if !error.is_empty() => Err(error),
        (Some(Value::Object(fields)), None) if fields.len() == 2 => {
            match (
                fields.get("wire").and_then(Value::as_str),
                fields.get("value"),
            ) {
                (Some(wire), Some(value)) => Ok(Output::new(json!({"kind":wire,"value":value}))),
                _ => Err("expected output with wire and value"),
            }
        }
        _ => Err("expected one output {wire,value} or an error string"),
    }
}

impl Run<'_> {
    fn external(&self, id: &str) -> bool {
        self.inventory().get(id).is_some_and(|record| {
            record.state() == Lifecycle::Alive
                && self.routing.registry.send(&record.factory).is_some()
        })
    }

    pub(crate) fn signal(&self, id: &str, name: &str, message: &Value) {
        if self.external(id)
            && self
                .inventory()
                .get(id)
                .is_some_and(|record| self.routing.registry.accepts_signal(&record.factory, name))
        {
            (self.routing.hooks.send)(Map::from_iter([
                ("kind".into(), json!("graph.node.signal")),
                ("node_id".into(), json!(id)),
                ("name".into(), json!(name)),
                ("message".into(), message.clone()),
            ]));
        }
    }

    // An interrupt asks every instance to cancel its work. It still owes
    // a completion for each firing; only retirement revokes those slots.
    pub(crate) fn interrupt_external(&self) {
        for record in self.inventory().records() {
            if self.external(&record.id) {
                cancel(&self.routing.hooks, &record.id, "interrupt");
            }
        }
    }

    pub(crate) fn external_done(&mut self, body: &Map<String, Value>) -> Result<bool, RunError> {
        let (Some(id), Some(firing)) = (
            body.get("node_id").and_then(Value::as_str),
            body.get("firing_id").and_then(Value::as_str),
        ) else {
            return Ok(false);
        };
        if !self.external(id) || !self.routing.is_open(id, firing) {
            return Ok(false);
        }
        // Consume before interpreting even an error. Replays cannot dispatch a
        // second result, or turn a completed firing into a failure.
        let routing = &mut self.routing;
        routing.close_firing(id, firing);
        let result = output(body).map_err(str::to_owned).and_then(|output| {
            let wire = output.message.get("kind").and_then(Value::as_str);
            let fields = routing.factory_output_fields(id, wire, &output.message)?;
            Ok((output.message, fields))
        });
        match result {
            Ok((message, fields)) => {
                let tag = fields.protocol_wire.clone();
                routing.route_output(&mut self.topology, id, &tag, message, Some(fields))?;
                routing.apply_completion(&mut self.topology, id, Status::Ok)?;
            }
            Err(error) => routing.emit(RunEvent::RunFailed {
                from: id.into(),
                failure: "external-node".into(),
                error,
                value: None,
            }),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::firing::{Activation, ActivationMessage, InputKind};
    use crate::graph::run::Fire;
    use crate::graph::value::{ArrivalFields, TypedArrival};
    use crate::graph::work::RunMeta;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn context_is_separate_from_semantic_input() {
        let meta = RunMeta {
            scope: "test-scope".into(),
            session_id: Some("s".into()),
            conversation_id: Some("root".into()),
            principal: Some("p".into()),
            model_snapshot: Some(json!({"key":"snapshot"})),
            ..RunMeta::default()
        };
        let sent = Rc::new(RefCell::new(Map::new()));
        let sink = sent.clone();
        let hooks = RunHooks {
            send: Box::new(move |body| *sink.borrow_mut() = body),
            context: meta.fire_context(),
            ..RunHooks::default()
        };
        let slot = |payload: Value| ActivationMessage {
            from: None,
            tag: "in".into(),
            message: payload.clone(),
            arrival: TypedArrival::factory(ArrivalFields {
                payload,
                ..ArrivalFields::default()
            }),
        };
        let activation = Activation {
            shape: InputKind::Product,
            whole: false,
            messages: vec![
                slot(json!({"value":null})),
                slot(json!({"value":"raw","semantic_value":1,"path":"hidden"})),
            ],
        };
        let fire = Fire {
            port: "in".into(),
            activation,
        };
        send(&hooks, "test", "n", "f", json!({}), Activate::Fire(fire));
        let body = sent.borrow();
        assert_eq!(body["input"], json!([null, 1]));
        assert_eq!(
            body["context"],
            json!({"scope":"test-scope","session_id":"s","conversation_id":"root","principal":"p",
                "model_snapshot":{"key":"snapshot"}})
        );
    }

    #[test]
    fn an_answer_has_one_output_and_nothing_beside_it() {
        let mut body = json!({
            "kind":"graph.node.done", "run_id":"r", "node_id":"n", "firing_id":"f",
            "output":{"wire":"out", "value":null},
        });
        let message = output(body.as_object().unwrap()).unwrap().message;
        assert_eq!(message, json!({"kind":"out","value":null}));
        body["extra"] = json!(true);
        assert!(output(body.as_object().unwrap()).is_err());
    }
}
