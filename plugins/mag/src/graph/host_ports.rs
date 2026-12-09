//! Host ports: the named places where a host feeds packets into a run and
//! reads outcomes out of it.
//!
//! A host port is a `host-port` actor whose input and output both carry a
//! `nefor.host.Packet`, an `(Int, T)` product of an occurrence number and a
//! value. Input ports admit packets in strict occurrence order; outcome ports
//! report packets for occurrences already admitted.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

use super::inventory::{Inventory, Lifecycle};
use super::plain::{is_table, items, lua_tostring, text};
use super::semantic;

const WIRE: &str = "nefor.graph.Value";

pub(crate) fn is_port(spec: &Value) -> bool {
    matches!(
        spec.get("factory").and_then(Value::as_str),
        Some("nefor.factory.host-port" | "host-port")
    )
}

fn owns_endpoint(spec: &Value, port: &Value) -> bool {
    let Some(endpoint) = port.get("endpoint").filter(|endpoint| is_table(endpoint)) else {
        return false;
    };
    endpoint.get("constructor").and_then(Value::as_str) == Some("ActorEndpoint")
        && endpoint
            .get("value")
            .filter(|value| is_table(value))
            .is_some_and(|value| value.get("id") == spec.get("id"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Outcome,
}

/// A run's compiled host ports and how far its input occurrences have got.
#[derive(Debug, Clone, Default)]
pub(crate) struct HostPorts {
    inputs: BTreeMap<String, Value>,
    outcomes: HashMap<String, String>,
    members: BTreeSet<String>,
    occurrence: i64,
    binding: Option<String>,
}

/// An outcome packet that names an occurrence the run never admitted; the
/// run fails with it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{error}")]
pub(crate) struct OutcomeFailure {
    pub(crate) error: String,
    pub(crate) failure: String,
    pub(crate) from: String,
}

/// Collects the host ports among a program's actors and checks each one.
pub(crate) fn compile(actors: &Value) -> Result<HostPorts, String> {
    let mut ports = HostPorts::default();
    for spec in items(Some(actors)) {
        if !is_port(spec) {
            continue;
        }
        let params = spec.get("params").filter(|params| is_table(params));
        let name = params.and_then(|params| text(params.get("name")));
        let direction = match params
            .and_then(|params| params.get("direction"))
            .and_then(Value::as_str)
        {
            Some("input") => Some(Direction::Input),
            Some("outcome") => Some(Direction::Outcome),
            _ => None,
        };
        let (Some(name), Some(direction)) = (name, direction) else {
            return Err("invalid host port declaration".into());
        };
        if ports.inputs.contains_key(name) || ports.outcomes.values().any(|known| known == name) {
            return Err(format!("duplicate host port name: {name}"));
        }
        let id = lua_tostring(spec.get("id"));
        ports.members.insert(id.clone());
        let input = spec.get("input").filter(|input| is_table(input));
        let output = spec
            .get("outputs")
            .and_then(|outputs| outputs.get(0))
            .filter(|output| is_table(output));
        let packet = input.is_some_and(|input| {
            let items = input.pointer("/type/items").and_then(Value::as_array);
            input.get("wire").and_then(Value::as_str) == Some(WIRE)
                && input.pointer("/type/kind").and_then(Value::as_str) == Some("product")
                && items.is_some_and(|items| {
                    items.len() == 2
                        && items[0].get("kind").and_then(Value::as_str) == Some("primitive")
                        && items[0].get("name").and_then(Value::as_str) == Some("Int")
                })
        });
        let matching = output.is_some_and(|output| {
            output.get("wire").and_then(Value::as_str) == Some(WIRE)
                && input.and_then(|input| input.get("type_id")) == output.get("type_id")
        });
        let (true, true, Some(input)) = (packet, matching, input) else {
            return Err(format!(
                "host port needs a matching nefor.host.Packet input and output: {name}"
            ));
        };
        if !owns_endpoint(spec, input) {
            return Err(format!(
                "host port input endpoint must belong to its own actor: {name}"
            ));
        }
        if items(spec.get("outputs"))
            .iter()
            .any(|output| !owns_endpoint(spec, output))
        {
            return Err(format!(
                "host port output endpoint must belong to its own actor: {name}"
            ));
        }
        match direction {
            Direction::Input => {
                ports.inputs.insert(name.to_owned(), input.clone());
            }
            Direction::Outcome => {
                ports.outcomes.insert(id, name.to_owned());
            }
        }
    }
    Ok(ports)
}

impl HostPorts {
    pub(crate) fn is_member(&self, id: &str) -> bool {
        self.members.contains(id)
    }

    /// Binds the ports to the host's binding token. A program with host ports
    /// needs a non-empty binding, and one without needs none.
    pub(crate) fn bind(&mut self, binding: Option<&str>) -> Result<(), String> {
        let bound = binding.is_some_and(|binding| !binding.is_empty());
        if self.members.is_empty() == bound {
            return Err("host ports and a non-empty host_binding must be supplied together".into());
        }
        self.binding = binding.map(str::to_owned);
        Ok(())
    }

    /// Admits a host packet on the input port `name` and returns the initial
    /// message that carries it into the graph. Delivering that message and
    /// draining the run afterwards is the caller's: this is the seam where the
    /// run hands it to topology.
    pub(crate) fn admit(
        &mut self,
        inventory: &Inventory<'_>,
        run_session: Option<&str>,
        session_id: Option<&str>,
        binding: &str,
        name: &str,
        packet: &Value,
    ) -> Result<Value, String> {
        let current = self.binding.as_deref();
        if current.is_none() || session_id != run_session || Some(binding) != current {
            return Err("stale host binding".into());
        }
        let Some(input) = self.inputs.get(name) else {
            return Err("unknown host input".into());
        };
        let actor = input
            .pointer("/endpoint/value/id")
            .and_then(Value::as_str)
            .and_then(|id| inventory.get(id));
        if actor.is_none_or(|actor| actor.state() == Lifecycle::Dead) {
            return Err("host input is unavailable".into());
        }
        let Value::Object(fields) = packet else {
            return Err("invalid host packet".into());
        };
        let occurrence = fields
            .get("occurrence")
            .filter(|occurrence| occurrence.is_i64() || occurrence.is_u64())
            .and_then(Value::as_i64);
        let (Some(occurrence), Some(value)) = (occurrence, fields.get("value")) else {
            return Err("invalid host packet".into());
        };
        if fields
            .keys()
            .any(|key| key != "occurrence" && key != "value")
        {
            return Err("invalid host packet".into());
        }
        let payload = json!([occurrence, value]);
        let valid = input
            .get("type")
            .map(|descriptor| semantic::violation(descriptor, &payload))
            .is_some_and(|violation| matches!(violation, Ok(None)));
        if !valid {
            return Err("invalid host input value".into());
        }
        if occurrence <= 0 || occurrence - 1 != self.occurrence {
            return Err("stale host occurrence".into());
        }
        self.occurrence = occurrence;
        Ok(json!({
            "to": input,
            "semantic_type": input.get("type").cloned().unwrap_or(Value::Null),
            "semantic_type_id": input.get("type_id").cloned().unwrap_or(Value::Null),
            "content": {"kind": WIRE, "value": payload},
        }))
    }

    /// The `mag.host.outcome` event for an output of `actor`, or `None` when
    /// `actor` is not an outcome port.
    pub(crate) fn observe(
        &self,
        session_id: Option<&str>,
        actor: &str,
        output: &Value,
    ) -> Result<Option<Value>, OutcomeFailure> {
        let Some(name) = self.outcomes.get(actor) else {
            return Ok(None);
        };
        let packet = output.get("semantic_value").or_else(|| output.get("value"));
        let occurrence = packet
            .and_then(|packet| packet.get(0))
            .filter(|occurrence| occurrence.is_i64() || occurrence.is_u64())
            .and_then(Value::as_i64)
            .filter(|occurrence| *occurrence >= 0 && *occurrence <= self.occurrence);
        let (Some(occurrence), Some(packet)) = (occurrence, packet) else {
            return Err(OutcomeFailure {
                error: "host outcome refers to an unadmitted occurrence".into(),
                failure: "host-port".into(),
                from: actor.to_owned(),
            });
        };
        let mut event = json!({
            "kind": "mag.host.outcome",
            "port": name,
            "packet": {"occurrence": occurrence},
        });
        if let Some(value) = packet.get(1) {
            event["packet"]["value"] = value.clone();
        }
        for (key, value) in [
            (
                "session_id",
                session_id.map(|id| Value::String(id.to_owned())),
            ),
            ("host_binding", self.binding.clone().map(Value::String)),
            ("semantic_type_id", output.get("semantic_type_id").cloned()),
            ("semantic_type", output.get("semantic_type").cloned()),
        ] {
            if let Some(value) = value {
                event[key] = value;
            }
        }
        Ok(Some(event))
    }
}

#[cfg(test)]
mod tests;
