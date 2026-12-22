//! External work uses the same inventory, firing slots and typed routes as
//! embedded work. Only the config sees the bus; these are the bodies MAG
//! writes for its actor to publish.
use super::{
    Activate, Lifecycle, Map, Output, Run, RunError, RunEvent, RunHooks, Status, Value, WorkHost,
};
use serde_json::json;

pub(super) fn send(
    hooks: &RunHooks,
    kind: &str,
    id: &str,
    firing: &str,
    params: Value,
    activation: Activate<'_>,
) {
    let mut metadata = Vec::new();
    let input = match activation {
        Activate::Resume(message) => message.clone(),
        Activate::Fire(fire) => {
            for message in &fire.activation.messages {
                let mut carried = Map::new();
                if let Some(messages) = message.message.get("messages") {
                    carried.insert("messages".into(), messages.clone());
                }
                if let Some(control) = &message.arrival.control_metadata {
                    carried.insert("control_metadata".into(), control.clone());
                }
                metadata.push(Value::Object(carried));
            }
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
        ("metadata".into(), Value::Array(metadata)),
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
    let metadata = body.get("metadata");
    if metadata.is_some_and(|m| !m.is_object() || !body.contains_key("output")) {
        return Err("expected metadata object alongside output");
    }
    if body.len() != 5 + usize::from(metadata.is_some())
        || body.get("kind").and_then(Value::as_str) != Some("graph.node.done")
    {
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
                (Some(wire), Some(value)) => {
                    let mut message = json!({"kind":wire,"value":value});
                    if let Some(metadata) = metadata {
                        message["control_metadata"] = metadata.clone();
                    }
                    Ok(Output::new(message))
                }
                _ => Err("expected output with wire and value"),
            }
        }
        _ => Err("expected one output {wire,value} or an error string"),
    }
}

// The inbox accepts the draft from this very firing. Its mag.firing row
// already names the input arrival. Keep the product and constructors intact
// so Project and Unpack can carry the observation alongside the live draft.
fn draft_decision(message: &Value, firing: &str) -> Option<super::Observation> {
    let decision = message.get("value")?;
    let outcome = decision.get(0)?;
    if outcome["constructor"] != "Answer" || outcome["value"]["constructor"] != "Ok" {
        return None;
    }
    let answer = json!({"constructor":"Ok", "value":{"firing_id":firing}});
    Some(super::Observation::of(
        message.get("kind").cloned(),
        Some(json!([{"constructor":"Answer", "value":answer}, decision.get(1)?])),
    ))
}

impl<H: WorkHost> Run<'_, H> {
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
            let mut fields = routing.factory_output_fields(id, wire, &output.message)?;
            if let Some(actor) = routing.inventory.get(id).filter(|a| {
                a.factory == "nefor.factory.nudges" && wire == Some("nefor.nudges.Decision")
            }) {
                fields.observation = actor
                    .type_arguments
                    .get(0)
                    .and_then(|ty| super::super::semantic::constructor(ty, "Ok").ok())
                    .filter(|ok| ok.payload["name"] == "nefor.dynamic.Draft")
                    .and_then(|_| draft_decision(&output.message, firing));
            }
            let answers = routing.host.external_reply(
                id,
                firing,
                &output.message,
                &mut fields.control_metadata,
            )?;
            Ok((output.message, fields, answers))
        });
        match result {
            Ok((message, fields, answers)) => {
                let tag = fields.protocol_wire.clone();
                routing.route_output(&mut self.topology, id, &tag, message, Some(fields))?;
                routing.apply_completion(&mut self.topology, id, Status::Ok)?;
                for answer in answers {
                    routing.on_done(&mut self.topology, &answer.node, answer.done)?;
                }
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
    fn dynamic_decision_journals_the_firing_and_routes_the_live_draft() {
        let draft = json!({"collection":{"items":["first","second"]}});
        let held = json!({"constructor":"Held","value":null});
        let payload = json!({"kind":"nefor.nudges.Decision", "value":[
            {"constructor":"Answer","value":{"constructor":"Ok","value":draft}}, held
        ]});
        let arrival = TypedArrival::factory(ArrivalFields {
            observation: draft_decision(&payload, "firing:7"),
            payload,
            ..ArrivalFields::default()
        });
        let row = RunEvent::arrival(&arrival).to_json();
        assert_eq!(row["kind"], "mag.arrival");
        assert_eq!(
            row["value"],
            json!({"kind":"nefor.nudges.Decision", "value":[
                {"constructor":"Answer","value":{"constructor":"Ok","value":{"firing_id":"firing:7"}}}, held
            ]})
        );
        assert_eq!(arrival.payload["value"][0]["value"]["value"], draft);
    }

    #[test]
    fn context_and_ordered_metadata_are_separate_from_semantic_input() {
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
        let slot = |payload: Value, control_metadata| ActivationMessage {
            from: None,
            tag: "in".into(),
            message: payload.clone(),
            arrival: TypedArrival::factory(ArrivalFields {
                payload,
                control_metadata,
                ..ArrivalFields::default()
            }),
        };
        let activation = Activation {
            shape: InputKind::Product,
            whole: false,
            messages: vec![
                slot(json!({"value":null}), None),
                slot(
                    json!({"value":"raw","semantic_value":1,"messages":[2],"path":"hidden"}),
                    Some(json!({"ref":3})),
                ),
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
            body["metadata"],
            json!([{}, {"messages":[2],"control_metadata":{"ref":3}}])
        );
        assert_eq!(
            body["context"],
            json!({"scope":"test-scope","session_id":"s","conversation_id":"root","principal":"p",
                "model_snapshot":{"key":"snapshot"}})
        );
    }

    #[test]
    fn done_metadata_cannot_replace_the_output_or_inject_semantic_fields() {
        let mut body = json!({
            "kind":"graph.node.done", "run_id":"r", "node_id":"n", "firing_id":"f",
            "output":{"wire":"out", "value":null},
            "metadata":{"semantic_value":"other", "kind":"fake"}
        });
        let message = output(body.as_object().unwrap()).unwrap().message;
        assert_eq!(
            message,
            json!({"kind":"out","value":null,"control_metadata":body["metadata"]})
        );
        body["extra"] = json!(true);
        assert!(output(body.as_object().unwrap()).is_err());
        body.as_object_mut().unwrap().remove("extra");
        body["metadata"] = json!([]);
        assert!(output(body.as_object().unwrap()).is_err());
        body["metadata"] = json!({});
        body.as_object_mut().unwrap().remove("output");
        body["error"] = json!("failed");
        assert_eq!(
            output(body.as_object().unwrap()),
            Err("expected metadata object alongside output")
        );
    }
}
