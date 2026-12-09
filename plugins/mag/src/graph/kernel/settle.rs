//! Terminal settlement and output observation.
//!
//! A run settles once: the first value that reaches the result boundary is
//! the run's result, later ones are reported and ignored. While the program
//! has operations, or operation triggers are queued or draining, an accepted
//! settlement waits until the queue is quiet, so a delta's failure can still
//! withdraw it.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::super::inventory::{Inventory, LogLevel};
use super::super::run::{Observed, Occurrence, ResultArrival, Run, RunHooks};
use super::super::semantic;
use super::super::topology::Topology;
use super::super::value::{PrivateFeedback, TypedArrival};
use super::super::work::{Answer, WorkRun};
use super::feedback::{image_references, stock_right_destination, TOOL_HANDLE};
use super::services::{RunServices, Trigger};
use super::HostCell;

/// Where a settlement's artifact comes from.
pub(crate) enum Artifact {
    /// A leaf output, persisted when it was observed.
    Persisted(Option<Value>),
    /// A value the boundary's steps reshaped: published as a `mag.result`
    /// arrival when the settlement is published.
    Synthetic(Box<TypedArrival>),
}

pub(crate) struct Settlement {
    pub(crate) from: String,
    pub(crate) result: Value,
    pub(crate) artifact: Artifact,
    /// The factory's status projection, shown in `mag.run_complete`.
    pub(crate) observation: Option<Value>,
}

/// What `take_run_complete` hands the host.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Completion {
    pub(crate) output_path: Option<String>,
    pub(crate) persisted: bool,
    pub(crate) result: Value,
    pub(crate) image_references: Option<Value>,
}

/// Publishes a reshaped result as a `mag.result` arrival; returns the
/// artifact and the arrival id.
pub(crate) type Synthesize<'a> = &'a mut dyn FnMut(ResultArrival) -> (Option<Value>, String);

fn event(kind: &str, fields: Value) -> Map<String, Value> {
    let mut body = match fields {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    body.insert("kind".into(), json!(kind));
    body
}

/// The sole terminal linearization point: the artifact and the completion
/// become visible together.
fn publish_completion<W: WorkRun>(
    services: &RunServices,
    host: &Rc<RefCell<W>>,
    synthesize: Synthesize<'_>,
    settlement: Settlement,
) {
    let Settlement {
        from,
        mut result,
        artifact,
        observation,
    } = settlement;
    let artifact = match artifact {
        Artifact::Persisted(artifact) => artifact,
        Artifact::Synthetic(transformed) => {
            let kind = result.get("kind").cloned();
            let mut payload = transformed.payload.clone();
            if let Some(fields) = payload.as_object_mut() {
                match &kind {
                    Some(kind) => fields.insert("kind".into(), kind.clone()),
                    None => fields.remove("kind"),
                };
            }
            let (artifact, arrival_id) = synthesize(ResultArrival {
                id: "mag.result".into(),
                wire: kind
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                descriptor: transformed.r#type.clone(),
                type_id: transformed.type_id.clone(),
                constructor_id: result
                    .get("constructor_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                payload,
                observation: transformed.observation.clone(),
            });
            if let Some(fields) = result.as_object_mut() {
                fields.insert("arrival_id".into(), json!(arrival_id));
            }
            artifact
        }
    };
    let output_path = artifact
        .as_ref()
        .and_then(|artifact| artifact.get("output_path"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let bindings = host.borrow().image_bindings();
    let completion = Completion {
        persisted: output_path.is_some(),
        output_path: output_path.clone(),
        image_references: image_references(&result, &bindings),
        result: result.clone(),
    };
    {
        let mut state = services.state.borrow_mut();
        state.terminal_from = Some(from.clone());
        state.run_complete = Some(completion);
    }
    let mut complete = event(
        "mag.run_complete",
        json!({"from": from, "result": observation.unwrap_or(result),
            "persisted": output_path.is_some()}),
    );
    if let Some(path) = output_path {
        complete.insert("output_path".into(), json!(path));
    }
    services.observe(complete);
}

/// Accepts the first settlement; reports any later one. While operations may
/// still change the run, the accepted one waits for quiescence.
pub(crate) fn settle_result<W: WorkRun>(
    services: &RunServices,
    host: &Rc<RefCell<W>>,
    synthesize: Synthesize<'_>,
    settlement: Settlement,
) {
    let (accepted, wait) = {
        let state = services.state.borrow();
        if state.operation_error.is_some() || state.operation_failed {
            return;
        }
        let accepted = state.terminal_from.clone().or_else(|| {
            state
                .pending_completion
                .as_ref()
                .map(|pending| pending.from.clone())
        });
        let wait = !state.operations.is_empty()
            || state.operation_draining
            || !state.operation_queue.is_empty();
        (accepted, wait)
    };
    if let Some(accepted_from) = accepted {
        services.observe(event(
            "mag.terminal_settlement_ignored",
            json!({"from": settlement.from, "accepted_from": accepted_from,
                "reason": "already_settled"}),
        ));
        return;
    }
    if wait {
        services.state.borrow_mut().pending_completion = Some(settlement);
    } else {
        publish_completion(services, host, synthesize, settlement);
    }
}

/// Publishes the waiting settlement once the operation queue is quiet. A
/// failed operation withdraws it.
pub(crate) fn settle_quiescent<'r, W: WorkRun + 'static>(
    services: &RunServices,
    host: &Rc<RefCell<W>>,
    run: &mut Run<'r, HostCell<W>>,
) -> bool {
    let pending = {
        let mut state = services.state.borrow_mut();
        if state.operation_failed {
            state.pending_completion = None;
            state.run_complete = None;
            return false;
        }
        if state.operation_draining || !state.operation_queue.is_empty() {
            return false;
        }
        state.pending_completion.take()
    };
    let Some(settlement) = pending else {
        return false;
    };
    publish_completion(
        services,
        host,
        &mut |arrival| run.synthesize_result(arrival),
        settlement,
    );
    true
}

/// A settlement through the boundary's steps, from `mag.result`.
pub(crate) fn synthetic(result: Value, transformed: TypedArrival) -> Settlement {
    Settlement {
        from: "mag.result".into(),
        result,
        observation: transformed
            .observation
            .as_ref()
            .map(|observation| Value::Object(observation.fields().clone())),
        artifact: Artifact::Synthetic(Box::new(transformed)),
    }
}

fn on_matches(operation: &Value, actor: &str, wire: &str) -> bool {
    let on = &operation["on"];
    on.pointer("/endpoint/value/id").and_then(Value::as_str) == Some(actor)
        && on.get("wire").and_then(Value::as_str) == Some(wire)
}

/// Host-port outcomes, operation triggers and the result boundary see every
/// actor output before routing persists and publishes it.
fn observe_output<W: WorkRun + 'static>(
    services: &RunServices,
    host: &Rc<RefCell<W>>,
    topology: &mut Topology,
    occurrence: &mut Occurrence<'_>,
) -> Observed {
    let sender = occurrence.sender().to_owned();
    let wire = occurrence.wire().to_owned();
    let outcome = {
        let state = services.state.borrow();
        state.host_ports.as_ref().map(|ports| {
            ports.observe(
                state.session_id.as_deref(),
                &sender,
                &Value::Object(occurrence.observed().clone()),
            )
        })
    };
    match outcome {
        Some(Err(failure)) => {
            services.state.borrow_mut().run_failed = Some(failure.error);
            return Observed::Rejected;
        }
        Some(Ok(Some(Value::Object(envelope)))) => services.bus(envelope),
        _ => {}
    }
    {
        let mut state = services.state.borrow_mut();
        if state.operation_failed || state.run_failed.is_some() {
            return Observed::Rejected;
        }
        let observed = occurrence.observed();
        let value = observed
            .get("semantic_value")
            .or_else(|| observed.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        let produced = observed.get("semantic_type").unwrap_or(&Value::Null);
        let collection_seq = occurrence.arrival().collection_seq;
        let triggered: Vec<Value> = state
            .operations
            .iter()
            .filter(|operation| {
                operation
                    .pointer("/on/endpoint/constructor")
                    .and_then(Value::as_str)
                    == Some("ActorEndpoint")
                    && on_matches(operation, &sender, &wire)
                    && semantic::accepts(&operation["on"]["type"], produced).unwrap_or(false)
            })
            .cloned()
            .collect();
        for operation in triggered {
            state.operation_queue.push_back(Trigger {
                collection_seq,
                operation,
                value: value.clone(),
            });
        }
    }
    let settlements = match topology.observe_result(&sender, &wire, occurrence.arrival()) {
        Ok(settlements) => settlements,
        Err(error) => {
            services.state.borrow_mut().hook_error = Some(error.into());
            return Observed::Rejected;
        }
    };
    let terminal = !settlements.is_empty();
    for settlement in settlements {
        let artifact = occurrence.persist().cloned();
        // Settlement can notify at once, before routing resumes.
        occurrence.publish_arrival();
        let settlement = match settlement.transformed {
            Some(transformed) => synthetic(settlement.result, transformed),
            None => Settlement {
                from: sender.clone(),
                result: settlement.result,
                artifact: Artifact::Persisted(artifact),
                observation: occurrence
                    .arrival()
                    .observation
                    .as_ref()
                    .map(|observation| Value::Object(observation.fields().clone())),
            },
        };
        settle_result(
            services,
            host,
            &mut |arrival| occurrence.synthesize_result(arrival),
            settlement,
        );
    }
    // An operation consumes the output, so its tool batch stays answered.
    if occurrence.arrival().transport.discard_tool_batch.is_some() {
        let consumed = services
            .state
            .borrow()
            .operations
            .iter()
            .any(|operation| on_matches(operation, &sender, &wire));
        if consumed {
            occurrence.arrival_mut().transport.discard_tool_batch = None;
        }
    }
    Observed::Accepted { terminal }
}

pub(crate) fn log(scope: &str, level: LogLevel, message: &str) {
    let level = match level {
        LogLevel::Info => "info",
        LogLevel::Warn => "warn",
        LogLevel::Error => "error",
    };
    tracing::info!(target: "mag::kernel", "[{level}] [{scope}] {message}");
}

pub(crate) fn log_hook(scope: String) -> impl FnMut(LogLevel, &str) {
    move |level, message| log(&scope, level, message)
}

/// Routing's hooks for one run, wired to its services and work host.
pub(crate) fn hooks<W: WorkRun + 'static>(
    services: &RunServices,
    host: &Rc<RefCell<W>>,
    scope: &str,
) -> RunHooks {
    let events = services.clone();
    let persist = services.clone();
    let (observe_services, observe_host) = (services.clone(), host.clone());
    let (defer_services, defer_host) = (services.clone(), host.clone());
    let (dropped_services, dropped_host) = (services.clone(), host.clone());
    let (routed_services, routed_host) = (services.clone(), host.clone());
    let clock = services.outbox.clock.clone();
    RunHooks {
        events: Box::new(move |event| {
            if let Value::Object(body) = event.to_json() {
                events.observe(body);
            }
        }),
        log: Box::new(log_hook(scope.to_owned())),
        persist_output: Box::new(move |node, output, ordinal| {
            persist.persist_output(node, output, ordinal)
        }),
        observe_output: Box::new(move |topology, occurrence| {
            observe_output(&observe_services, &observe_host, topology, occurrence)
        }),
        defer_feedback: Some(Box::new(
            move |topology: &Topology,
                  inventory: &Inventory<'_>,
                  sender: &str,
                  wire: &str,
                  output: &Map<String, Value>,
                  arrival: &TypedArrival,
                  ordinal: u64| {
                let destination = if wire == TOOL_HANDLE {
                    let state = defer_services.state.borrow();
                    stock_right_destination(
                        topology,
                        inventory,
                        &state.operations,
                        sender,
                        &arrival.type_id,
                    )
                } else {
                    None
                };
                let token = defer_host.borrow_mut().claim_arrival(
                    sender,
                    wire,
                    output,
                    arrival,
                    ordinal,
                    destination.as_deref(),
                )?;
                Some(PrivateFeedback {
                    token,
                    destination: destination.unwrap_or_default(),
                })
            },
        )),
        dropped: Box::new(move |dropped| {
            let super::super::run::Dropped::ToolBatch(token, reason) = dropped;
            let mut answers = Vec::new();
            dropped_host
                .borrow_mut()
                .discard_tool_batch(token, reason, &mut answers);
            dropped_services
                .state
                .borrow_mut()
                .pending_answers
                .extend(answers);
        }),
        arrival_routed: Box::new(move |token| {
            let mut answers: Vec<Answer> = Vec::new();
            routed_host.borrow_mut().arrival_routed(token, &mut answers);
            routed_services
                .state
                .borrow_mut()
                .pending_answers
                .extend(answers);
        }),
        now_ms: Box::new(move || clock()),
    }
}
