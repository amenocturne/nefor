//! Host ports: the named places where a host feeds packets into a run and reads
//! packets out of it while the run lives.
//!
//! A packet is an `(Int, T)`: an occurrence number and a value. The host counts
//! what it feeds in from one, over all its inputs, and what comes out names the
//! occurrence it came of.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::arrival::Arrival;
use crate::program::{ActorSpec, Modification, Port};

const HOST_PORT: &str = "nefor.factory.host-port";

/// The host ports of one run.
#[derive(Debug)]
pub(crate) struct HostPorts {
    /// The token the host started the run with, so that it cannot feed another.
    binding: String,
    inputs: HashMap<String, Port>,
    /// The name of each outcome by its actor.
    outcomes: HashMap<String, String>,
    occurrence: i64,
}

pub(crate) fn is_host_port(actor: &ActorSpec) -> bool {
    actor.factory == HOST_PORT
}

impl HostPorts {
    /// The ports of a program, bound to the token of its host. A program without
    /// host ports has no host, so it gets `None`.
    pub(crate) fn bind(
        program: &Modification,
        binding: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let mut ports = Self::of(program)?;
        match (ports.inputs.len() + ports.outcomes.len(), binding) {
            (0, None) => Ok(None),
            (1.., Some(binding)) => {
                ports.binding = binding.to_owned();
                Ok(Some(ports))
            }
            _ => Err("host ports and a non-empty host_binding must be supplied together".into()),
        }
    }

    pub(crate) fn of(program: &Modification) -> Result<Self, String> {
        let mut ports = Self {
            binding: String::new(),
            inputs: HashMap::new(),
            outcomes: HashMap::new(),
            occurrence: 0,
        };
        for actor in program.actors.iter().filter(|actor| is_host_port(actor)) {
            let params = &actor.params;
            let (Some(name), Some(direction)) =
                (params["name"].as_str(), params["direction"].as_str())
            else {
                return Err("invalid host port declaration".into());
            };
            if ports.inputs.contains_key(name) || ports.outcomes.values().any(|known| known == name)
            {
                return Err(format!("duplicate host port name: {name}"));
            }
            match direction {
                "input" => {
                    ports.inputs.insert(name.to_owned(), actor.input.clone());
                }
                "outcome" => {
                    ports.outcomes.insert(actor.id.clone(), name.to_owned());
                }
                _ => return Err("invalid host port declaration".into()),
            }
        }
        Ok(ports)
    }

    /// Takes in a packet for the input `name`: the port to send it to, and the
    /// packet as MAG has it.
    pub(crate) fn admit(
        &mut self,
        binding: &str,
        name: &str,
        packet: &Value,
    ) -> Result<(Port, Value), String> {
        if binding != self.binding {
            return Err("stale host binding".into());
        }
        let port = self.inputs.get(name).ok_or("unknown host input")?;
        let fields = packet.as_object().filter(|fields| fields.len() == 2);
        let (Some(occurrence), Some(value)) = (
            fields.and_then(|fields| fields.get("occurrence")?.as_i64()),
            fields.and_then(|fields| fields.get("value")),
        ) else {
            return Err("invalid host packet".into());
        };
        let packet = json!([occurrence, value]);
        if port.ty.violation(&packet).is_some() {
            return Err("invalid host input value".into());
        }
        if occurrence != self.occurrence + 1 {
            return Err("stale host occurrence".into());
        }
        self.occurrence = occurrence;
        Ok((port.clone(), packet))
    }

    /// What the host is told of an output, if it is of an outcome port.
    pub(crate) fn outcome(
        &self,
        session_id: &str,
        arrival: &Arrival,
    ) -> Option<Result<Value, String>> {
        let name = self.outcomes.get(&arrival.from)?;
        let packet = arrival.payload.typed_value();
        let admitted = packet[0]
            .as_i64()
            .filter(|occurrence| (0..=self.occurrence).contains(occurrence));
        let Some(occurrence) = admitted else {
            return Some(Err("host outcome refers to an unadmitted occurrence".into()));
        };
        Some(Ok(json!({
            "kind": "mag.host.outcome",
            "port": name,
            "packet": {"occurrence": occurrence, "value": packet[1]},
            "session_id": session_id,
            "host_binding": self.binding,
            "semantic_type_id": arrival.ty.id(),
            "semantic_type": arrival.ty,
        })))
    }
}
