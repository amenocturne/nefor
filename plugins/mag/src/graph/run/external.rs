//! External work uses the same inventory, firing slots and typed routes as
//! embedded work. Only the config sees the bus; these are NCP bodies.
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
