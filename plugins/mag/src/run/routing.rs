//! How a value gets from the node that said it to those it is for.

use serde::Serialize;
use serde_json::{json, Value};

use super::{Run, Told, Triggered, Worker};
use crate::arrival::{Arrival, Payload, StreamEvent};
use crate::program::InitialMessage;
use crate::transform::{Destination, Transformed};
use crate::types::Type;

const UNIT_WIRE: &str = "mag.Unit";
const RESULT: &str = "mag.result";
const DYNAMIC_LIST: &str = "nefor.dynamic.DynamicList";

/// A value that has got to the result of the run.
#[derive(Debug)]
pub(super) struct Settlement {
    arrival: Arrival,
    /// Whether it is no longer what its node said, so the run says it once more.
    reshaped: bool,
}

impl Run {
    /// What `actor` says on `wire`, if its node type lets it say that.
    pub(super) fn output(
        &mut self,
        actor: &str,
        wire: &str,
        payload: Payload,
    ) -> Result<Arrival, String> {
        let port = self
            .actors
            .get(actor)
            .and_then(|actor| actor.spec.output(wire));
        let Some(port) = port else {
            return Err(format!(
                "actor '{actor}' emitted undeclared typed output wire '{wire}'"
            ));
        };
        let ty = port.ty.clone();
        let mut constructor_id = None;
        let mut said = &ty;
        if ty.is_adt() {
            let value = payload.value.as_ref();
            let name = value.and_then(|value| value["constructor"].as_str());
            let Some(name) = name else {
                return Err(format!(
                    "actor '{actor}' emitted an ADT without a canonical constructor"
                ));
            };
            let Some(constructor) = ty.constructor(name) else {
                return Err(format!(
                    "actor '{actor}' emitted constructor '{name}' outside its declared ADT"
                ));
            };
            constructor_id = Some(constructor.id.clone());
            said = &constructor.payload;
        }
        if payload.stream.is_none() {
            // Only the structural nodes know how to say a stream.
            if said.is_named(DYNAMIC_LIST) {
                return Err(format!(
                    "actor '{actor}' emitted an invalid DynamicList protocol event on '{wire}'"
                ));
            }
            if let Some(violation) = ty.violation(payload.typed_value()) {
                return Err(format!(
                    "actor '{actor}' emitted malformed semantic value on '{wire}': {violation}"
                ));
            }
        }
        self.counts.arrivals += 1;
        Ok(Arrival {
            id: format!("arrival:{}", self.counts.arrivals),
            from: actor.to_owned(),
            edge_id: format!("factory:{actor}:{wire}"),
            wire: wire.to_owned(),
            ty,
            constructor_id,
            payload,
        })
    }

    /// Hands an output to all it is for: the host, the operations it triggers, the
    /// result of the run and other actors. In a run that has failed it goes nowhere.
    pub(super) fn route(&mut self, arrival: Arrival) {
        let outcome = self
            .host_ports
            .as_ref()
            .and_then(|ports| ports.outcome(&self.about.session_id, &arrival));
        match outcome {
            Some(Ok(outcome)) => self.tell(outcome),
            Some(Err(error)) => self.end.failed = Some(error),
            None => {}
        }
        if self.end.failed.is_some() {
            return;
        }
        for operation in &self.operations {
            if operation.on.actor == arrival.from && operation.on.wire == arrival.wire {
                self.triggered.push_back(Triggered {
                    operation: operation.clone(),
                    value: arrival.payload.typed_value().clone(),
                });
            }
        }
        let settlements = self.settlements(&arrival);
        self.say_arrival(&arrival);
        for settlement in settlements {
            self.settle(settlement);
        }
        for route in self.graph.routes_from(&arrival.from, &arrival.wire) {
            let destination = Destination::input(&route.to);
            let transformed =
                (self.assemblies).transform(&destination, arrival.clone(), &route.transforms);
            if let Some(Transformed { mut arrival, .. }) = transformed {
                arrival.wire.clone_from(&route.to.wire);
                if self.actors.contains_key(&route.to.actor) {
                    self.fire(&route.to.actor, Some(&arrival), arrival.payload.clone());
                }
            }
        }
    }

    /// What an output is as the result of the run, if it is that.
    fn settlements(&mut self, arrival: &Arrival) -> Vec<Settlement> {
        let result = self.result.clone();
        let leaves = result.leaves.iter();
        leaves
            .filter(|leaf| leaf.port.actor == arrival.from && leaf.port.wire == arrival.wire)
            .filter_map(|leaf| {
                (self.assemblies).transform(&Destination::Result, arrival.clone(), &leaf.steps)
            })
            .filter(|settled| {
                let stream = &settled.arrival.payload.stream;
                !matches!(stream, Some(StreamEvent::Item { .. }))
            })
            .map(|Transformed { arrival, reshaped }| Settlement {
                arrival: Arrival {
                    wire: "out".into(),
                    ..arrival
                },
                reshaped,
            })
            .collect()
    }

    /// Settles what no actor has a part in.
    pub(super) fn settle_without_actors(&mut self) {
        let unit = Type::primitive("Unit");
        for flow in &self.result.clone().through {
            let start = Arrival {
                id: String::new(),
                from: "mag.control".into(),
                edge_id: String::new(),
                wire: UNIT_WIRE.into(),
                constructor_id: Some(unit.id().to_owned()),
                ty: unit.clone(),
                payload: Payload::default(),
            };
            let settled = (self.assemblies).transform(&Destination::Result, start, &flow.steps);
            if let Some(Transformed { arrival, .. }) = settled {
                self.settle(Settlement {
                    arrival,
                    reshaped: true,
                });
            }
        }
    }

    fn settle(&mut self, settlement: Settlement) {
        let from = match settlement.reshaped {
            true => RESULT,
            false => &settlement.arrival.from,
        };
        if let Some(accepted_from) = &self.end.settled_by {
            let ignored = json!({
                "from": from, "accepted_from": accepted_from, "reason": "already_settled",
            });
            return self.observe("mag.terminal_settlement_ignored", ignored);
        }
        self.end.settled_by = Some(from.to_owned());
        if self.operations.is_empty() {
            self.complete(settlement);
        } else {
            self.end.waiting = Some(settlement);
        }
    }

    pub(super) fn complete(&mut self, settlement: Settlement) {
        #[derive(Serialize)]
        struct Named<'a, T> {
            #[serde(flatten)]
            payload: T,
            semantic_type: &'a Type,
            semantic_type_id: &'a str,
            constructor_id: &'a str,
            arrival_id: &'a str,
        }
        let mut arrival = settlement.arrival;
        let constructor_id = arrival
            .constructor_id
            .unwrap_or_else(|| arrival.ty.id().to_owned());
        arrival.constructor_id = Some(constructor_id.clone());
        if settlement.reshaped {
            self.counts.arrivals += 1;
            arrival.id = format!("arrival:{}", self.counts.arrivals);
            arrival.from = RESULT.into();
            arrival.edge_id = format!("kernel:{RESULT}:{}", arrival.wire);
            self.say_arrival(&arrival);
        }
        let result = json!(Named {
            payload: arrival.payload.named(&arrival.wire),
            semantic_type: &arrival.ty,
            semantic_type_id: arrival.ty.id(),
            constructor_id: &constructor_id,
            arrival_id: &arrival.id,
        });
        let completed = json!({"from": arrival.from, "result": result});
        self.observe("mag.run_complete", completed);
        self.end.completed = Some(result);
    }

    /// Sends a value of the run's own to an actor.
    pub(super) fn send_initial(&mut self, message: &InitialMessage) {
        self.counts.initial_messages += 1;
        let to = &message.to;
        let id = format!("initial:{}", self.counts.initial_messages);
        let arrival = Arrival {
            from: "mag.control".into(),
            edge_id: format!("initial:{id}"),
            id,
            wire: to.wire.clone(),
            ty: message.ty.clone(),
            constructor_id: Some(message.ty.id().to_owned()),
            payload: Payload::of(message.content.value.clone()),
        };
        let destination = Destination::input(to);
        let transformed = (self.assemblies).transform(&destination, arrival, &message.transforms);
        if let Some(Transformed { arrival, .. }) = transformed {
            if self.actors.contains_key(&to.actor) {
                self.say_arrival(&arrival);
                self.fire(&to.actor, Some(&arrival), arrival.payload.clone());
            }
        }
    }

    fn say_arrival(&mut self, arrival: &Arrival) {
        #[derive(Serialize)]
        struct Said<'a, T> {
            arrival_id: &'a str,
            from: &'a str,
            edge_id: &'a str,
            wire: &'a str,
            semantic_type_id: &'a str,
            semantic_type: &'a Type,
            #[serde(skip_serializing_if = "Option::is_none")]
            constructor_id: &'a Option<String>,
            value: T,
        }
        self.observe(
            "mag.arrival",
            Said {
                arrival_id: &arrival.id,
                from: &arrival.from,
                edge_id: &arrival.edge_id,
                wire: &arrival.wire,
                semantic_type_id: arrival.ty.id(),
                semantic_type: &arrival.ty,
                constructor_id: &arrival.constructor_id,
                value: arrival.payload.named(&arrival.wire),
            },
        );
    }

    /// Fires an actor that lives with a value, which came as `arrival` unless
    /// someone outside sent it. A structural node answers at once.
    pub(super) fn fire(&mut self, id: &str, arrival: Option<&Arrival>, input: Payload) {
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        let first = !std::mem::replace(&mut actor.ready, true);
        let mut firing = json!({"id": id, "arrivals": {}});
        if let Some(arrival) = arrival {
            let whole = actor.spec.input.ty.is_product();
            firing["port"] = json!(actor.node.input_port(&arrival.wire));
            firing["shape"] = json!(if whole { "product" } else { "single" });
            firing["arrivals"] = json!([{"arrival_id": arrival.id, "wire": arrival.wire}]);
        }
        if first {
            self.observe("mag.actor_ready", json!({"id": id}));
        }
        self.counts.firings += 1;
        let firing_id = format!("firing:{}", self.counts.firings);
        firing["firing_id"] = json!(firing_id);
        self.observe("mag.firing", firing);
        self.open_firing(id, &firing_id);
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        let spec = actor.spec.clone();
        match &mut actor.worker {
            Worker::Config(kind) => {
                #[derive(Serialize)]
                struct Work<'a> {
                    kind: &'a str,
                    node_id: &'a str,
                    firing_id: &'a str,
                    params: &'a Value,
                    input: &'a Value,
                    context: &'a Value,
                }
                self.lines.say(&Told {
                    run_id: &self.about.run_id,
                    message: Work {
                        kind,
                        node_id: id,
                        firing_id: &firing_id,
                        params: &spec.params,
                        input: input.typed_value(),
                        context: &self.context,
                    },
                });
            }
            Worker::Structural(structural) => {
                let answer = structural.fire(id, &spec.params, input);
                let (outputs, broken) = match answer {
                    Ok(outputs) => (outputs, None),
                    Err(broken) => (Vec::new(), Some(broken)),
                };
                for output in outputs {
                    match self.output(id, output.wire, output.payload) {
                        Ok(arrival) => self.route(arrival),
                        Err(error) => return self.fail(id, "typed-output", error, None),
                    }
                }
                self.close_firing(id, &firing_id);
                match broken {
                    None => self.say_unit(id),
                    Some(broken) => {
                        let error = format!("actor '{id}' failed with mag.Failed");
                        self.fail(id, "mag.Failed", error, Some(broken.by(id)));
                    }
                }
            }
        }
    }

    /// Says `Unit` for an actor that has an output for having done its work.
    pub(super) fn say_unit(&mut self, id: &str) {
        let declared = self
            .actors
            .get(id)
            .is_some_and(|actor| actor.spec.output(UNIT_WIRE).is_some());
        if declared {
            if let Ok(arrival) = self.output(id, UNIT_WIRE, Payload::of(Value::Null)) {
                self.route(arrival);
            }
        }
    }

    fn open_firing(&mut self, id: &str, firing_id: &str) {
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        actor.open_firings.push(firing_id.to_owned());
        if actor.open_firings.len() == 1 {
            actor.busy_since = std::time::Instant::now();
            self.observe("mag.actor_busy", json!({"id": id}));
        }
    }

    pub(super) fn close_firing(&mut self, id: &str, firing_id: &str) {
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        actor.open_firings.retain(|open| open != firing_id);
        if actor.open_firings.is_empty() {
            let busy_ms = actor.busy_since.elapsed().as_millis() as u64;
            self.observe("mag.actor_idle", json!({"id": id, "busy_ms": busy_ms}));
        }
    }
}
