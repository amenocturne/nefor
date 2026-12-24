use std::cell::RefCell;
use std::rc::Rc;
#[cfg(test)]
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::error::MagError;
use crate::graph::kernel::Kernel;
use crate::graph::registry::Registry;
use crate::graph::run::RunError;
use crate::graph::structural::Structural;
use crate::kernel::{ApplyOutcome, RunCompletion, RunMetadata, TeardownReason};

/// The test registry shared by tests.
#[cfg(test)]
fn testing() -> Result<&'static Registry, MagError> {
    static TESTING: OnceLock<Registry> = OnceLock::new();
    if let Some(registry) = TESTING.get() {
        return Ok(registry);
    }
    let registry = Registry::testing().map_err(|error| MagError::Graph(error.to_string()))?;
    Ok(TESTING.get_or_init(|| registry))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn graph(error: RunError) -> MagError {
    MagError::Graph(error.to_string())
}

pub(crate) struct RustRuntime {
    kernel: RefCell<Kernel<'static>>,
}
impl RustRuntime {
    pub(crate) fn new(registry: &'static Registry) -> Result<Self, MagError> {
        for factory in registry.names() {
            if registry.send(factory).is_none() && Structural::of(factory).is_none() {
                return Err(MagError::Graph(format!(
                    "factory '{factory}' must declare run.send"
                )));
            }
        }
        let kernel = Kernel::new(registry, Rc::new(now_ms));
        Ok(Self {
            kernel: RefCell::new(kernel),
        })
    }

    pub(crate) fn registry_names(&self) -> Result<Vec<String>, MagError> {
        Ok(self.kernel.borrow().registry_names())
    }

    /// Serializable factory declarations for MAG library validation.
    pub(crate) fn registry_contracts(&self) -> Result<Value, MagError> {
        Ok(self.kernel.borrow().registry_contracts())
    }

    /// What each factory's nodes mean for approval, by factory identity.
    pub(crate) fn registry_approvals(&self) -> Result<Value, MagError> {
        Ok(self.kernel.borrow().registry_approvals())
    }

    /// Creates a run context.
    pub(crate) fn begin_run_with_metadata(
        &self,
        run: RunMetadata<'_>,
    ) -> Result<ApplyOutcome, MagError> {
        Ok(self.kernel.borrow_mut().begin_run_with_metadata(run))
    }

    /// Validates a complete immutable program before any run exists.
    pub(crate) fn preflight_program(
        &self,
        initial: &Value,
        operations: &[Value],
    ) -> Result<ApplyOutcome, MagError> {
        Ok(self.kernel.borrow().preflight_program(initial, operations))
    }

    /// Validates a program and its host binding for execution.
    pub(crate) fn preflight_execute(
        &self,
        initial: &Value,
        operations: &[Value],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        Ok(self
            .kernel
            .borrow()
            .preflight_execute(initial, operations, binding))
    }

    /// Applies a run's program as its first modification.
    pub(crate) fn start_bound_program(
        &self,
        run_id: &str,
        modification: &Value,
        operations: &[Value],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        self.kernel
            .borrow_mut()
            .start_bound_program(run_id, modification, operations, binding)
            .map_err(graph)
    }

    /// Applies one program delta to a run.
    pub(crate) fn apply(
        &self,
        run_id: &str,
        modification: &Value,
    ) -> Result<ApplyOutcome, MagError> {
        self.kernel
            .borrow_mut()
            .apply(run_id, modification)
            .map_err(graph)
    }

    /// Admits a host packet on a named input port.
    pub(crate) fn host_input(
        &self,
        run_id: &str,
        session_id: &str,
        binding: &str,
        port: &str,
        packet: &Value,
    ) -> Result<ApplyOutcome, MagError> {
        self.kernel
            .borrow_mut()
            .host_input(run_id, session_id, binding, port, packet)
            .map_err(graph)
    }

    pub(crate) fn external_done(
        &self,
        body: &Map<String, Value>,
    ) -> Result<Option<String>, MagError> {
        self.kernel.borrow_mut().external_done(body).map_err(graph)
    }

    pub(crate) fn signal(&self, run_id: &str, node_id: &str, name: &str, message: &Value) {
        self.kernel.borrow().signal(run_id, node_id, name, message);
    }

    /// Hands a live actor its owner's result as a firing of its own.
    pub(crate) fn resume_actor(
        &self,
        run_id: &str,
        actor_id: &str,
        message: &Value,
    ) -> Result<bool, MagError> {
        self.kernel
            .borrow_mut()
            .resume_actor(run_id, actor_id, message)
            .map_err(graph)
    }

    /// Reaps the run's live actors with `reason` and drops the context.
    /// False when no live context existed.
    pub(crate) fn end_run(&self, run_id: &str, reason: TeardownReason) -> Result<bool, MagError> {
        Ok(self.kernel.borrow_mut().end_run(run_id, reason))
    }

    /// The live run ids, sorted.
    pub(crate) fn run_ids(&self) -> Result<Vec<String>, MagError> {
        Ok(self.kernel.borrow().run_ids())
    }

    /// Asks the nodes of a run to end what they work on.
    pub(crate) fn interrupt_run(&self, run_id: &str) -> Result<(), MagError> {
        self.kernel
            .borrow_mut()
            .interrupt_run(run_id)
            .map_err(graph)
    }

    /// A deferred workflow reply; the owning run.
    pub(crate) fn bus_deferred_reply(
        &self,
        reply: &Map<String, Value>,
    ) -> Result<Option<String>, MagError> {
        self.kernel
            .borrow_mut()
            .bus_deferred_reply(reply)
            .map_err(graph)
    }

    /// Takes a run's completion, once.
    pub(crate) fn take_run_complete(
        &self,
        run_id: &str,
    ) -> Result<Option<RunCompletion>, MagError> {
        Ok(self.kernel.borrow_mut().take_run_complete(run_id))
    }

    /// Takes a run's unhandled failure, once.
    pub(crate) fn take_run_failed(&self, run_id: &str) -> Result<Option<String>, MagError> {
        Ok(self.kernel.borrow_mut().take_run_failed(run_id))
    }

    pub(crate) fn drain_emits(&self) -> Result<Vec<Map<String, Value>>, MagError> {
        self.kernel.borrow_mut().drain_emits().map_err(graph)
    }
}
#[test]
fn example_registry_loads() {
    let runtime = RustRuntime::new(testing().unwrap()).unwrap();
    assert!(!runtime.registry_names().unwrap().is_empty());
}
