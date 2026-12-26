//! How a value gets from the node that said it to those it is for.

use serde::Serialize;
use serde_json::{json, Value};

use super::{Outcome, Run, Told};
use crate::arrival::Arrival;
use crate::nodes::Work;
use crate::program::{InitialMessage, Transform};
use crate::transform::Destination;
use crate::types::Type;

/// What the run itself says comes from here …
const CONTROL: &str = "mag.control";
/// … and its result from here, unless that is just an output of an actor.
const RESULT: &str = "mag.result";

/// The value of an arrival as messages carry it, `kind` being its wire.
#[derive(Serialize)]
struct Named<'a> {
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: &'a Option<Value>,
}

impl<'a> Named<'a> {
    fn of(arrival: &'a Arrival) -> Self {
        Self {
            kind: &arrival.wire,
            value: &arrival.value,
        }
    }
}

impl Run {
    /// What `actor` says on `wire`, if its node type lets it say that.
    pub(super) fn output(
        &mut self,
        actor: &str,
        wire: &str,
        value: Value,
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
        if ty.is_adt() {
            let Some(name) = value["constructor"].as_str() else {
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
        }
        if let Some(violation) = ty.violation(&value) {
            return Err(format!(
                "actor '{actor}' emitted malformed semantic value on '{wire}': {violation}"
            ));
        }
        Ok(Arrival {
            id: self.next_arrival_id(),
            from: actor.to_owned(),
            edge_id: format!("factory:{actor}:{wire}"),
            wire: wire.to_owned(),
            ty,
            constructor_id,
            value: Some(value),
        })
    }

    fn next_arrival_id(&mut self) -> String {
        self.counts.arrivals += 1;
        format!("arrival:{}", self.counts.arrivals)
    }

    /// Hands an output to all it is for: the result of the run and other actors. In a
    /// run that has failed it goes nowhere.
    pub(super) fn route(&mut self, arrival: Arrival) {
        if matches!(self.outcome, Some(Outcome::Failed(_))) {
            return;
        }
        self.say_arrival(&arrival);
        let program = self.program.clone();
        for leaf in &program.result.leaves {
            if leaf.port.is(&arrival.from, &arrival.wire) {
                self.settle(arrival.clone(), &leaf.steps);
            }
        }
        for traversal in &program.operations {
            if traversal.on.is(&arrival.from, &arrival.wire) {
                if let Err(error) = self.start_worker(traversal, arrival.value()) {
                    return self.fail(&arrival.from, "traverse", error);
                }
            }
        }
        let Some(actor) = self.actors.get(&arrival.from) else {
            return;
        };
        for route in actor.routes.clone() {
            if route.from.wire != arrival.wire {
                continue;
            }
            let destination = Destination::input(&route.to);
            let transformed =
                (self.assemblies).transform(&destination, arrival.clone(), &route.transforms);
            if let Some(mut arrival) = transformed {
                arrival.wire.clone_from(&route.to.wire);
                self.fire(&route.to.actor, arrival);
            }
        }
    }

    /// Settles what no actor has a part in.
    pub(super) fn settle_without_actors(&mut self) {
        let unit = Type::primitive("Unit");
        let program = self.program.clone();
        for flow in &program.result.through {
            let start = Arrival {
                id: String::new(),
                from: CONTROL.into(),
                edge_id: String::new(),
                wire: "mag.Unit".into(),
                constructor_id: Some(unit.id().to_owned()),
                ty: unit.clone(),
                value: None,
            };
            self.settle(start, &flow.steps);
        }
    }

    /// Takes a value to the result of the run. The first one that gets there is it.
    fn settle(&mut self, arrival: Arrival, steps: &[Transform]) {
        #[derive(Serialize)]
        struct ResultValue<'a> {
            #[serde(flatten)]
            named: Named<'a>,
            semantic_type: &'a Type,
            semantic_type_id: &'a str,
            constructor_id: &'a str,
            arrival_id: &'a str,
        }
        let is_output = arrival.from != CONTROL && steps.is_empty();
        let Some(mut arrival) = (self.assemblies).transform(&Destination::Result, arrival, steps)
        else {
            return;
        };
        if self.outcome.is_some() {
            return;
        }
        arrival.wire = "out".into();
        let constructor_id = arrival
            .constructor_id
            .unwrap_or_else(|| arrival.ty.id().to_owned());
        arrival.constructor_id = Some(constructor_id.clone());
        if !is_output {
            arrival.id = self.next_arrival_id();
            arrival.from = RESULT.into();
            arrival.edge_id = format!("kernel:{RESULT}:{}", arrival.wire);
            self.say_arrival(&arrival);
        }
        let result = json!(ResultValue {
            named: Named::of(&arrival),
            semantic_type: &arrival.ty,
            semantic_type_id: arrival.ty.id(),
            constructor_id: &constructor_id,
            arrival_id: &arrival.id,
        });
        let completed = json!({"from": arrival.from, "result": result});
        self.observe("mag.run_complete", completed);
        self.end_with(Outcome::Completed(result));
    }

    /// Sends a value of the run's own to an actor.
    pub(super) fn send_initial(&mut self, message: &InitialMessage) {
        self.counts.initial_messages += 1;
        let to = &message.to;
        let id = format!("initial:{}", self.counts.initial_messages);
        let arrival = Arrival {
            from: CONTROL.into(),
            edge_id: format!("initial:{id}"),
            id,
            wire: to.wire.clone(),
            ty: message.ty.clone(),
            constructor_id: Some(message.ty.id().to_owned()),
            value: Some(message.content.value.clone()),
        };
        let destination = Destination::input(to);
        let transformed = (self.assemblies).transform(&destination, arrival, &message.transforms);
        if let Some(arrival) = transformed {
            self.say_arrival(&arrival);
            self.fire(&to.actor, arrival);
        }
    }

    fn say_arrival(&mut self, arrival: &Arrival) {
        #[derive(Serialize)]
        struct Said<'a> {
            arrival_id: &'a str,
            from: &'a str,
            edge_id: &'a str,
            wire: &'a str,
            semantic_type_id: &'a str,
            semantic_type: &'a Type,
            #[serde(skip_serializing_if = "Option::is_none")]
            constructor_id: &'a Option<String>,
            value: Named<'a>,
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
                value: Named::of(arrival),
            },
        );
    }

    /// Fires an actor with a value. A structural node answers at once.
    fn fire(&mut self, id: &str, arrival: Arrival) {
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        let first = !std::mem::replace(&mut actor.ready, true);
        let spec = actor.spec.clone();
        self.counts.firings += 1;
        let firing_id = format!("firing:{}", self.counts.firings);
        let whole = spec.input.ty.is_product();
        let firing = json!({
            "id": id,
            "port": actor.node.input_port(&arrival.wire),
            "shape": if whole { "product" } else { "single" },
            "arrivals": [{"arrival_id": arrival.id, "wire": arrival.wire}],
            "firing_id": firing_id,
        });
        if first {
            self.observe("mag.actor_ready", json!({"id": id}));
        }
        self.observe("mag.firing", firing);
        self.open_firing(id, &firing_id);
        let Some(actor) = self.actors.get_mut(id) else {
            return;
        };
        match &mut actor.worker {
            Work::Config(kind) => {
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
                        input: arrival.value(),
                        context: &self.context,
                    },
                });
            }
            Work::Structural(structural) => {
                let outputs = match structural.fire(id, &spec.params, arrival.value()) {
                    Ok(outputs) => outputs,
                    Err(error) => return self.fail(id, "structural", error.into()),
                };
                for (wire, value) in outputs {
                    match self.output(id, wire, value) {
                        Ok(arrival) => self.route(arrival),
                        Err(error) => return self.fail(id, "typed-output", error),
                    }
                }
                self.close_firing(id, &firing_id);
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
