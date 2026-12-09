//! The run lifecycle: the kernel's run registry and everything one run holds
//! beyond routing.
//!
//! A run context is created at `begin_run` and dropped at `end_run`. Each has
//! its own inventory, topology and routing ([`Run`]), its own work host and
//! the services they share ([`RunServices`]): run-stamped lifecycle events,
//! arrival-artifact persistence, terminal settlement, the operation queue and
//! host ports. Nothing crosses contexts.
//!
//! Every lifecycle event carries the run id, the run's observation sequence
//! and a clock stamp. Events and bus envelopes land on one queue the host
//! drains with [`Kernel::drain_emits`].
//!
//! Wire ids the run puts on the shared bus carry the run's scope token,
//! `r<K>`, minted once per kernel and never reused; inside a context ids stay
//! the program's own.

mod apply;
mod feedback;
mod services;
mod settle;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::host_ports;
use super::inventory::{ActorRecord, Inventory, Lifecycle};
use super::operations::{self, TemplateTopology};
use super::plain::quote;
use super::registry::Registry;
use super::run::{Done, Fire, Run, RunError, WorkHost};
use super::semantic;
use super::topology::{InitialMessage, ResultBoundary, Topology};
use super::work::{Answer, RunMeta, Settled, WorkRun, WorkRuns};
use crate::kernel::{ApplyOutcome, BeginRunOutcome, RunCompletion, RunMetadata, TeardownReason};

use apply::{event, validate_logical_nodes};
#[cfg(test)]
pub(crate) use services::OutputSink;
pub(crate) use services::{Clock, FsSink, Persistence, RunServices};

pub(crate) use services::{Outbox, RunState};
use settle::{settle_quiescent, settle_result, synthetic};

/// The run's work host, shared with routing's hooks. Routing never holds it
/// across a hook, and the host never calls back into the run.
pub(crate) struct HostCell<W>(Rc<RefCell<W>>);

impl<W: WorkRun> WorkHost for HostCell<W> {
    fn open(&mut self, record: &ActorRecord, answers: &mut Vec<Done>) -> Result<(), String> {
        self.0.borrow_mut().open(record, answers)
    }

    fn fire(&mut self, id: &str, firing_id: &str, fire: &Fire, answers: &mut Vec<Done>) {
        self.0.borrow_mut().fire(id, firing_id, fire, answers);
    }

    fn resume(&mut self, id: &str, firing_id: &str, message: &Value, answers: &mut Vec<Done>) {
        self.0.borrow_mut().resume(id, firing_id, message, answers);
    }

    fn kill(&mut self, id: &str) {
        self.0.borrow_mut().kill(id);
    }
}

struct RunContext<'r, W: WorkRun + 'static> {
    meta: RunMeta,
    run: Run<'r, HostCell<W>>,
    host: Rc<RefCell<W>>,
    services: RunServices,
    logical_paths: HashSet<String>,
    logical_actors: HashMap<String, Vec<Value>>,
    output_failed: bool,
}

fn outcome(result: Result<(), String>) -> ApplyOutcome {
    match result {
        Ok(()) => ApplyOutcome {
            ok: true,
            error: None,
        },
        Err(error) => ApplyOutcome {
            ok: false,
            error: Some(error),
        },
    }
}

impl<'r, W: WorkRun + 'static> RunContext<'r, W> {
    /// Applies answers the host gave in a routing hook, until none are left,
    /// and surfaces an error a hook could not return.
    fn settle_pending(&mut self) -> Result<(), RunError> {
        loop {
            let pending = std::mem::take(&mut self.services.state.borrow_mut().pending_answers);
            if pending.is_empty() {
                break;
            }
            for answer in pending {
                self.run.on_done(&answer.node, answer.done)?;
            }
        }
        if let Some(error) = self.services.state.borrow_mut().hook_error.take() {
            return Err(error);
        }
        match self.host.borrow_mut().take_failure() {
            Some(failure) => Err(RunError::Host(failure)),
            None => Ok(()),
        }
    }

    /// Applies the answers of one host call.
    fn answer(&mut self, answers: Vec<Answer>) -> Result<(), RunError> {
        for answer in answers {
            self.run.on_done(&answer.node, answer.done)?;
            self.settle_pending()?;
        }
        self.settle_pending()
    }

    /// Admits a bus reply's values, then its answers.
    fn settled(&mut self, settled: Settled) -> Result<(), RunError> {
        self.answer(settled.answers)?;
        for admission in settled.admissions {
            let accepted = self.admit(&admission.actor, &admission.value)?;
            self.services.bus(event(
                "mag.deferred_reply_received",
                json!({"id": admission.reply_id, "accepted": accepted}),
            ));
        }
        Ok(())
    }

    /// Materializes and applies queued operation triggers, in order. The
    /// first failure fails the run and drops the queue. Returns false once an
    /// operation failed.
    fn drain_operations(&mut self) -> Result<bool, RunError> {
        {
            let mut state = self.services.state.borrow_mut();
            if state.operation_draining || state.operation_failed {
                return Ok(!state.operation_failed);
            }
            state.operation_draining = true;
        }
        loop {
            let trigger = {
                let mut state = self.services.state.borrow_mut();
                if state.operation_failed {
                    break;
                }
                state.operation_queue.pop_front()
            };
            let Some(trigger) = trigger else {
                break;
            };
            let id = quote(
                trigger
                    .operation
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            let error = match operations::materialize(&trigger.operation, &trigger.value) {
                Err(error) => Some(format!("operation {id} materialization failed: {error}")),
                Ok(delta) => {
                    let applied = self.apply_typed_delta(&delta, trigger.collection_seq)?;
                    (!applied.ok).then(|| {
                        format!(
                            "operation {id} delta rejected: {}",
                            applied.error.as_deref().unwrap_or("unknown rejection")
                        )
                    })
                }
            };
            if let Some(error) = error {
                let mut state = self.services.state.borrow_mut();
                state.operation_error = Some(error.clone());
                state.operation_failed = true;
                state.operation_queue.clear();
                state.pending_completion = None;
                state.run_complete = None;
                state.run_failed = Some(error);
            }
        }
        self.services.state.borrow_mut().operation_draining = false;
        settle_quiescent(&self.services, &self.host, &mut self.run);
        Ok(!self.services.state.borrow().operation_failed)
    }

    fn bootstrap_result(&mut self) -> Result<(), RunError> {
        for settlement in self.run.topology_mut().bootstrap_result()? {
            let Some(transformed) = settlement.transformed else {
                continue;
            };
            let run = &mut self.run;
            settle_result(
                &self.services,
                &self.host,
                &mut |arrival| run.synthesize_result(arrival),
                synthetic(settlement.result, transformed),
            );
        }
        Ok(())
    }

    /// Kills every live actor through the fold, then releases the host.
    fn reap(mut self, reason: &str) {
        let mut leftovers: Vec<String> = self
            .run
            .inventory()
            .records()
            .filter(|record| record.state() == Lifecycle::Alive)
            .map(|record| record.id.clone())
            .collect();
        if !leftovers.is_empty() {
            leftovers.sort();
            // A kill-only modification of live ids always validates.
            let _ = self.fold(&json!({"kills": leftovers}), &HashMap::new(), None, reason);
        }
        self.host.borrow_mut().close();
        self.run.topology_mut().clear();
    }
}

/// The run registry and the kernel API the host drives.
pub(crate) struct Kernel<'r, F: WorkRuns>
where
    F::Run: 'static,
{
    registry: &'r Registry,
    hosts: F,
    runs: BTreeMap<String, RunContext<'r, F::Run>>,
    run_seq: u64,
    outbox: Rc<Outbox>,
    persistence: Rc<RefCell<Option<Persistence>>>,
}

fn unknown_run(run_id: &str) -> String {
    format!("unknown run '{run_id}' (not begun, or already ended)")
}

/// Checks a whole program, as `preflight_topology` does: its topology against
/// an empty run, then its actors against the registry.
fn preflight_topology(registry: &Registry, modification: &Value) -> Result<(), String> {
    let topology = Topology::new();
    topology
        .preflight(modification, &[])
        .map_err(|error| error.to_string())?;
    let mut actors = modification.clone();
    if let Some(fields) = actors.as_object_mut() {
        fields.remove("routes");
        fields.remove("messages");
    }
    Inventory::new(Some(registry))
        .apply(
            &actors,
            &HashMap::new(),
            &mut super::inventory::NoHooks,
            || {},
        )
        .map(|_| ())
        .map_err(|error| error.0)
}

impl<'r, F: WorkRuns> Kernel<'r, F>
where
    F::Run: 'static,
{
    pub(crate) fn new(
        registry: &'r Registry,
        hosts: F,
        clock: Clock,
        persistence: Option<Persistence>,
    ) -> Self {
        Self {
            registry,
            hosts,
            runs: BTreeMap::new(),
            run_seq: 0,
            outbox: Rc::new(Outbox {
                queue: RefCell::new(Vec::new()),
                clock,
            }),
            persistence: Rc::new(RefCell::new(persistence)),
        }
    }

    pub(crate) fn registry_names(&self) -> Vec<String> {
        self.registry.names().map(str::to_owned).collect()
    }

    pub(crate) fn registry_contracts(&self) -> Value {
        self.registry.contracts()
    }

    pub(crate) fn registry_approvals(&self) -> Value {
        self.registry.approvals()
    }

    fn open_context(&mut self, mut meta: RunMeta) -> Result<RunContext<'r, F::Run>, String> {
        self.run_seq += 1;
        meta.scope = format!("r{}", self.run_seq);
        let services = RunServices {
            state: Rc::new(RefCell::new(RunState {
                run_id: meta.run_id.clone(),
                session_id: meta.session_id.clone(),
                ..RunState::default()
            })),
            outbox: self.outbox.clone(),
            persistence: self.persistence.clone(),
        };
        let host = Rc::new(RefCell::new(self.hosts.open(&meta, services.clone())?));
        let hooks = settle::hooks(&services, &host, &meta.scope);
        Ok(RunContext {
            run: Run::new(
                Inventory::new(Some(self.registry)),
                self.registry,
                HostCell(host.clone()),
                hooks,
            ),
            host,
            services,
            meta,
            logical_paths: HashSet::new(),
            logical_actors: HashMap::new(),
            output_failed: false,
        })
    }

    fn reap_run(&mut self, run_id: &str, reason: &str) -> bool {
        match self.runs.remove(run_id) {
            Some(context) => {
                context.reap(reason);
                true
            }
            None => false,
        }
    }

    /// Creates a run context and emits `mag.run_started`. A run id may be live
    /// once. Beginning a run under another session first reaps every context
    /// of a previous session; their ids are returned.
    pub(crate) fn begin_run(&mut self, meta: RunMeta) -> BeginRunOutcome {
        let refuse = |error: String| BeginRunOutcome {
            ok: false,
            error: Some(error),
            reaped: Vec::new(),
        };
        if meta.run_id.is_empty() {
            return refuse("begin_run requires a string run_id".into());
        }
        if self.runs.contains_key(&meta.run_id) {
            return refuse(format!("run '{}' is already live", meta.run_id));
        }
        let stale: Vec<String> = self
            .runs
            .iter()
            .filter(|(_, context)| context.meta.session_id != meta.session_id)
            .map(|(run_id, _)| run_id.clone())
            .collect();
        for run_id in &stale {
            self.reap_run(run_id, "reaped");
        }
        let context = match self.open_context(meta) {
            Ok(context) => context,
            Err(error) => return refuse(error),
        };
        let mut started = Map::new();
        started.insert("kind".into(), json!("mag.run_started"));
        for (key, value) in [
            ("run_id", Some(&context.meta.run_id)),
            ("parent_run_id", context.meta.parent_run_id.as_ref()),
            ("run_name", context.meta.run_name.as_ref()),
            ("session_id", context.meta.session_id.as_ref()),
            ("scope", Some(&context.meta.scope)),
            ("principal", context.meta.principal.as_ref()),
        ] {
            if let Some(value) = value {
                started.insert(key.into(), json!(value));
            }
        }
        context.services.observe(started);
        self.runs.insert(context.meta.run_id.clone(), context);
        BeginRunOutcome {
            ok: true,
            error: None,
            reaped: stale,
        }
    }

    pub(crate) fn begin_run_with_metadata(&mut self, run: RunMetadata<'_>) -> BeginRunOutcome {
        self.begin_run(RunMeta {
            run_id: run.run_id.to_owned(),
            scope: String::new(),
            parent_run_id: run.parent_run_id.map(str::to_owned),
            run_name: Some(run.run_name.to_owned()),
            session_id: run.session_id.map(str::to_owned),
            principal: run.principal.map(str::to_owned),
            conversation_id: run.conversation_id.map(str::to_owned),
            model_snapshot: run
                .model_snapshot
                .and_then(|snapshot| serde_json::to_value(snapshot).ok()),
        })
    }

    fn preflight(
        &self,
        initial: &Value,
        program_operations: &[Value],
        binding: Option<Option<&str>>,
    ) -> Result<(), String> {
        operations::preflight(
            initial,
            &Value::Array(program_operations.to_vec()),
            self.registry,
            &Topology::new() as &dyn TemplateTopology,
        )?;
        validate_logical_nodes(&HashSet::new(), &HashMap::new(), initial)?;
        preflight_topology(self.registry, initial)?;
        let mut ports = host_ports::compile(initial.get("actors").unwrap_or(&Value::Null))?;
        if let Some(binding) = binding {
            ports.bind(binding)?;
        }
        Ok(())
    }

    /// Validates a complete immutable program before any run exists.
    pub(crate) fn preflight_program(
        &self,
        initial: &Value,
        program_operations: &[Value],
    ) -> ApplyOutcome {
        outcome(self.preflight(initial, program_operations, None))
    }

    /// Validates a program and its host binding for execution.
    pub(crate) fn preflight_execute(
        &self,
        initial: &Value,
        program_operations: &[Value],
        binding: Option<&str>,
    ) -> ApplyOutcome {
        outcome(self.preflight(initial, program_operations, Some(binding)))
    }

    /// Starts a run's program: binds its host ports, installs its result
    /// boundary and applies it as the run's first modification. Actors open
    /// lazily at their first satisfied input.
    pub(crate) fn start_bound_program(
        &mut self,
        run_id: &str,
        modification: &Value,
        program_operations: &[Value],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, RunError> {
        let registry = self.registry;
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(outcome(Err(unknown_run(run_id))));
        };
        let checked = match operations::preflight(
            modification,
            &Value::Array(program_operations.to_vec()),
            registry,
            &Topology::new() as &dyn TemplateTopology,
        ) {
            Ok(checked) => checked,
            Err(error) => return Ok(outcome(Err(error))),
        };
        let mut ports =
            match host_ports::compile(modification.get("actors").unwrap_or(&Value::Null)) {
                Ok(ports) => ports,
                Err(error) => return Ok(outcome(Err(error))),
            };
        if let Err(error) = ports.bind(binding) {
            return Ok(outcome(Err(error)));
        }
        {
            let mut state = context.services.state.borrow_mut();
            state.host_ports = Some(ports);
            state.operations = checked;
        }
        let boundary = modification
            .pointer("/result/from")
            .filter(|boundary| {
                let type_id = boundary.get("type_id").and_then(Value::as_str);
                boundary
                    .get("type")
                    .filter(|ty| ty.is_object() || ty.is_array())
                    .and_then(|ty| semantic::id(ty).ok())
                    .is_some_and(|id| Some(id.as_str()) == type_id)
            })
            .map(ResultBoundary::from_json);
        let boundary = match boundary {
            Some(Ok(boundary)) => boundary,
            _ => {
                return Ok(outcome(Err(
                    "initial artifact needs a typed StoredBoundary result.from".into(),
                )))
            }
        };
        context.run.topology_mut().set_result(Some(boundary));
        let types = modification
            .get("types")
            .and_then(Value::as_object)
            .filter(|types| !types.is_empty())
            .cloned();
        let mut program = modification.clone();
        if let Some(fields) = program.as_object_mut() {
            fields.remove("result");
            if types.is_none() {
                fields.remove("types");
            }
            if types.is_some() {
                for spec in fields
                    .get_mut("actors")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(spec) = spec.as_object_mut() {
                        spec.insert("semantic_strict".into(), Value::Bool(true));
                    }
                }
            }
        }
        if let Some(types) = &types {
            context.run.register_type_declarations(types);
        }
        let applied = context.apply_with_logical_nodes(&program, &HashMap::new(), None)?;
        if applied.ok {
            context.bootstrap_result()?;
            context.drain_operations()?;
        }
        Ok(applied)
    }

    /// Admits a host packet on a named input port.
    pub(crate) fn host_input(
        &mut self,
        run_id: &str,
        session_id: &str,
        binding: &str,
        port: &str,
        packet: &Value,
    ) -> Result<ApplyOutcome, RunError> {
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(outcome(Err(unknown_run(run_id))));
        };
        let admitted = {
            let mut state = context.services.state.borrow_mut();
            let state = &mut *state;
            match state.host_ports.as_mut() {
                Some(ports) => ports.admit(
                    context.run.inventory(),
                    state.session_id.as_deref(),
                    Some(session_id),
                    binding,
                    port,
                    packet,
                ),
                None => Err("stale host binding".into()),
            }
        };
        let message = match admitted {
            Ok(message) => message,
            Err(error) => return Ok(outcome(Err(error))),
        };
        let message = InitialMessage {
            to: match message.get("to").and_then(super::topology::Port::from_json) {
                Some(to) => to,
                None => return Ok(outcome(Err("host input is unavailable".into()))),
            },
            transforms: Vec::new(),
            semantic_type: message["semantic_type"].clone(),
            semantic_type_id: message["semantic_type_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            content: message["content"].clone(),
        };
        context.run.initial(&message)?;
        context.settle_pending()?;
        context.drain_operations()?;
        Ok(outcome(Ok(())))
    }

    /// Applies one program delta to a run.
    pub(crate) fn apply(
        &mut self,
        run_id: &str,
        modification: &Value,
    ) -> Result<ApplyOutcome, RunError> {
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(outcome(Err(unknown_run(run_id))));
        };
        let applied = context.apply_typed_delta(modification, None)?;
        if applied.ok {
            context.drain_operations()?;
        }
        Ok(applied)
    }

    pub(crate) fn steer_run(
        &mut self,
        run_id: &str,
        actor_id: &str,
        message: &Value,
    ) -> Result<bool, RunError> {
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(false);
        };
        let mut answers = Vec::new();
        let steered = context
            .host
            .borrow_mut()
            .steer(actor_id, message, &mut answers);
        context.answer(answers)?;
        Ok(steered)
    }

    /// Hands a live actor its owner's result as a firing of its own.
    pub(crate) fn resume_actor(
        &mut self,
        run_id: &str,
        actor_id: &str,
        message: &Value,
    ) -> Result<bool, RunError> {
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(false);
        };
        if context.run.inventory().state_of(actor_id) != Lifecycle::Alive {
            return Ok(false);
        }
        context.run.resume(actor_id, message)?;
        context.settle_pending()?;
        context.drain_operations()?;
        Ok(true)
    }

    /// Reaps a run's live actors through the fold, with `reason` on every
    /// `mag.actor_killed`, and drops the context.
    pub(crate) fn end_run(&mut self, run_id: &str, reason: TeardownReason) -> bool {
        self.reap_run(run_id, reason.as_str())
    }

    pub(crate) fn run_ids(&self) -> Vec<String> {
        self.runs.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn state_of(&self, run_id: &str, actor_id: &str) -> Lifecycle {
        self.runs
            .get(run_id)
            .map_or(Lifecycle::NeverExisted, |context| {
                context.run.inventory().state_of(actor_id)
            })
    }

    pub(crate) fn fail_output(&mut self, run_id: &str) -> bool {
        match self.runs.get_mut(run_id) {
            Some(context) => {
                context.output_failed = true;
                true
            }
            None => false,
        }
    }

    /// The run's newest persisted output, after the host flushed deferred
    /// feedback.
    pub(crate) fn output_evidence(&mut self, run_id: &str) -> RunCompletion {
        let path = self.runs.get_mut(run_id).and_then(|context| {
            context.host.borrow_mut().flush_feedback();
            context.services.state.borrow().last_output_path.clone()
        });
        RunCompletion {
            persisted: path.is_some(),
            output_path: path,
            result: None,
            image_references: None,
        }
    }

    pub(crate) fn output_failed(&self, run_id: &str) -> bool {
        self.runs
            .get(run_id)
            .is_some_and(|context| context.output_failed)
    }

    /// Gracefully interrupts a run's in-flight work; the run stays alive and
    /// winds down through its nodes' normal failure paths.
    pub(crate) fn interrupt_run(&mut self, run_id: &str, failure: &str) -> Result<u64, RunError> {
        let Some(context) = self.runs.get_mut(run_id) else {
            return Ok(0);
        };
        let mut answers = Vec::new();
        let settled = context.host.borrow_mut().interrupt(failure, &mut answers);
        context.answer(answers)?;
        context.drain_operations()?;
        context.services.observe(event(
            "mag.run_interrupted",
            json!({"interrupted": settled}),
        ));
        Ok(settled)
    }

    /// Offers a bus reply to each run in turn; the first that claims it owns
    /// it. Returns the owning run's id.
    fn offer(
        &mut self,
        drain: bool,
        mut reply: impl FnMut(&mut F::Run) -> Settled,
    ) -> Result<Option<String>, RunError> {
        for (run_id, context) in self.runs.iter_mut() {
            let settled = reply(&mut context.host.borrow_mut());
            if !settled.claimed {
                continue;
            }
            context.settled(settled)?;
            if drain {
                context.drain_operations()?;
            }
            return Ok(Some(run_id.clone()));
        }
        Ok(None)
    }

    pub(crate) fn bus_observation(
        &mut self,
        id: &str,
        operation: &str,
        binding: &str,
        value: &Value,
    ) -> Result<Option<String>, RunError> {
        let observation = Map::from_iter([
            ("id".to_owned(), json!(id)),
            ("operation".to_owned(), json!(operation)),
            ("binding".to_owned(), json!(binding)),
            ("value".to_owned(), value.clone()),
        ]);
        self.offer(false, |host| host.bus_observation(&observation))
    }

    #[cfg(test)]
    pub(crate) fn bus_response(
        &mut self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
    ) -> Result<Option<String>, RunError> {
        self.bus_response_with_tool_artifact(id, result, error, completion_delivery, None)
    }

    /// Delivers a correlated capability response to the run that asked.
    pub(crate) fn bus_response_with_tool_artifact(
        &mut self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<Option<String>, RunError> {
        let mut response = Map::new();
        response.insert("id".into(), json!(id));
        for (key, value) in [
            ("full_tool_output_path", artifact.map(|path| json!(path))),
            ("result", result.cloned()),
            ("error", error.map(|error| json!(error))),
            (
                "completion_delivery",
                completion_delivery.map(|delivery| json!(delivery)),
            ),
        ] {
            if let Some(value) = value {
                response.insert(key.into(), value);
            }
        }
        self.offer(true, |host| host.bus_response(&response))
    }

    /// The prepared-write diagnostic of the run that owns `id`, stamped but
    /// not emitted.
    pub(crate) fn record_prepared_write(
        &mut self,
        id: &str,
        output: &Value,
    ) -> Result<Option<Map<String, Value>>, RunError> {
        for context in self.runs.values_mut() {
            let recorded = context.host.borrow_mut().record_prepared_write(id, output);
            context.settle_pending()?;
            if let Some(event) = recorded {
                return Ok(Some(context.services.stamp(event)));
            }
        }
        Ok(None)
    }

    /// A deferred workflow reply. Unclaimed, a delivered reply is receipted
    /// as not accepted.
    pub(crate) fn bus_deferred_reply(
        &mut self,
        reply: &Map<String, Value>,
    ) -> Result<Option<String>, RunError> {
        let owner = self.offer(true, |host| host.bus_deferred_reply(reply))?;
        if owner.is_none() && reply.get("disposition").and_then(Value::as_str) == Some("deliver") {
            let mut receipt = event("mag.deferred_reply_received", json!({"accepted": false}));
            if let Some(id) = reply.get("id") {
                receipt.insert("id".into(), id.clone());
            }
            self.outbox.queue.borrow_mut().push(receipt);
        }
        Ok(owner)
    }

    /// Takes a run's completion, once.
    pub(crate) fn take_run_complete(&mut self, run_id: &str) -> Option<RunCompletion> {
        let context = self.runs.get_mut(run_id)?;
        let mut state = context.services.state.borrow_mut();
        if state.run_complete_taken {
            return None;
        }
        let completion = state.run_complete.clone()?;
        state.run_complete_taken = true;
        Some(RunCompletion {
            output_path: completion.output_path,
            persisted: completion.persisted,
            result: Some(completion.result),
            image_references: completion.image_references,
        })
    }

    /// Takes a run's unhandled failure, once.
    pub(crate) fn take_run_failed(&mut self, run_id: &str) -> Option<String> {
        let context = self.runs.get_mut(run_id)?;
        let failed = context.services.state.borrow_mut().run_failed.take();
        failed
    }

    /// A conversation or compaction event: the runs whose work claimed it.
    /// A session boundary is the work hosts' alone.
    pub(crate) fn canonical_event(
        &mut self,
        from: &str,
        body: &Map<String, Value>,
    ) -> Result<Vec<String>, RunError> {
        let boundary = {
            let mut hosts: Vec<_> = self
                .runs
                .values()
                .map(|context| context.host.borrow_mut())
                .collect();
            let mut runs: Vec<&mut F::Run> = hosts.iter_mut().map(|host| &mut **host).collect();
            self.hosts
                .session_boundary(from, body, &mut runs)
                .map_err(RunError::Host)?
        };
        if boundary {
            return Ok(Vec::new());
        }
        let mut claimed = Vec::new();
        for (run_id, context) in self.runs.iter_mut() {
            let mut answers = Vec::new();
            let mine = context.host.borrow_mut().event(from, body, &mut answers);
            context.answer(answers)?;
            if mine {
                claimed.push(run_id.clone());
            }
        }
        Ok(claimed)
    }

    pub(crate) fn pump_feedback_artifacts(&mut self) -> bool {
        let mut any = false;
        for context in self.runs.values() {
            if context.host.borrow_mut().pump_feedback() {
                any = true;
            }
        }
        any
    }

    /// Moves every run's compaction forward, then hands over everything
    /// emitted since the last drain.
    pub(crate) fn drain_emits(&mut self) -> Result<Vec<Map<String, Value>>, RunError> {
        for context in self.runs.values_mut() {
            let mut answers = Vec::new();
            context.host.borrow_mut().pump(&mut answers);
            context.answer(answers)?;
            context.drain_operations()?;
        }
        Ok(std::mem::take(&mut *self.outbox.queue.borrow_mut()))
    }
}

#[cfg(test)]
mod tests;
