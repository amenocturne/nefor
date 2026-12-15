//! The graph runtime the plugin's dispatch loop drives: the run lifecycle in
//! [`Kernel`] over the Lua work host in [`WorkBridge`], holding every live
//! run.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
#[cfg(test)]
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::error::MagError;
use crate::graph::kernel::Kernel;
use crate::graph::registry::Registry;
use crate::graph::run::RunError;
use crate::kernel::{ApplyOutcome, BeginRunOutcome, RunCompletion, RunMetadata, TeardownReason};
use crate::work_bridge::WorkBridge;

/// The example registry shared by tests.
#[cfg(test)]
fn shipped() -> Result<&'static Registry, MagError> {
    static SHIPPED: OnceLock<Registry> = OnceLock::new();
    if let Some(registry) = SHIPPED.get() {
        return Ok(registry);
    }
    let registry = Registry::shipped().map_err(|error| MagError::Graph(error.to_string()))?;
    Ok(SHIPPED.get_or_init(|| registry))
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
    name: Option<String>,
    kernel: RefCell<Kernel<'static, WorkBridge>>,
    /// The work host's Lua state, for `work_lua`.
    #[cfg(test)]
    #[allow(dead_code)]
    lua: mlua::Lua,
}

impl RustRuntime {
    /// Loads the work host at `entry` (`lua/mag-kernel/work-host.lua`).
    #[cfg(test)]
    pub(crate) fn load(
        entry: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
    ) -> Result<Self, MagError> {
        Self::load_over(entry, lua_trees, data_root, shipped()?)
    }

    /// [`Self::load`] over another registry, as a newer or older plugin
    /// would see the same work host.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn load_with_registry(
        entry: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
        registry: &'static Registry,
    ) -> Result<Self, MagError> {
        Self::load_over(entry, lua_trees, data_root, registry)
    }

    pub(crate) fn load_over(
        entry: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
        registry: &'static Registry,
    ) -> Result<Self, MagError> {
        let bridge = WorkBridge::load(entry, lua_trees, data_root)?;
        for factory in registry.names() {
            if registry.send(factory).is_none() && !bridge.has_factory(factory)? {
                return Err(MagError::Graph(format!(
                    "factory '{factory}' has no embedded implementation; declare run.send"
                )));
            }
        }
        let name = bridge.name();
        tracing::info!(entry = %name.as_deref().unwrap_or("<unnamed>"), "mag work host loaded");
        #[cfg(test)]
        let lua = bridge.lua().clone();
        let kernel = Kernel::new(registry, bridge, Rc::new(now_ms));
        Ok(Self {
            name,
            kernel: RefCell::new(kernel),
            #[cfg(test)]
            lua,
        })
    }

    /// The name `mag.hello` advertises.
    pub(crate) fn kernel_name(&self) -> Option<String> {
        self.name.clone()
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

    /// Creates a run context; beginning a run under another session reaps
    /// the previous session's contexts, whose ids come back in the outcome.
    pub(crate) fn begin_run_with_metadata(
        &self,
        run: RunMetadata<'_>,
    ) -> Result<BeginRunOutcome, MagError> {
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

    pub(crate) fn fail_output(&self, run_id: &str) -> Result<bool, MagError> {
        Ok(self.kernel.borrow_mut().fail_output(run_id))
    }

    pub(crate) fn output_failed(&self, run_id: &str) -> Result<bool, MagError> {
        Ok(self.kernel.borrow().output_failed(run_id))
    }

    /// Gracefully interrupts a run's in-flight work; returns how many
    /// requests settled.
    pub(crate) fn interrupt_run(&self, run_id: &str, failure: &str) -> Result<u64, MagError> {
        self.kernel
            .borrow_mut()
            .interrupt_run(run_id, failure)
            .map_err(graph)
    }

    /// A correlated observation (a provider stream event); the owning run.
    pub(crate) fn bus_observation(
        &self,
        id: &str,
        operation: &str,
        binding: &str,
        value: &Value,
    ) -> Result<Option<String>, MagError> {
        self.kernel
            .borrow_mut()
            .bus_observation(id, operation, binding, value)
            .map_err(graph)
    }

    /// A correlated capability response; the owning run.
    pub(crate) fn bus_response_with_tool_artifact(
        &self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<Option<String>, MagError> {
        self.kernel
            .borrow_mut()
            .bus_response_with_tool_artifact(id, result, error, completion_delivery, artifact)
            .map_err(graph)
    }

    pub(crate) fn bus_response(
        &self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
    ) -> Result<Option<String>, MagError> {
        self.bus_response_with_tool_artifact(id, result, error, completion_delivery, None)
    }

    /// Returns the owning run's stamped
    /// diagnostic, without emitting it.
    pub(crate) fn record_prepared_write(
        &self,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, MagError> {
        self.kernel
            .borrow_mut()
            .record_prepared_write(id)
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

    /// A conversation or compaction event: the runs whose work claimed it.
    pub(crate) fn canonical_event(
        &self,
        source: &str,
        body: &Map<String, Value>,
    ) -> Result<Vec<String>, MagError> {
        self.kernel
            .borrow_mut()
            .canonical_event(source, body)
            .map_err(graph)
    }

    /// Moves compaction forward, then hands over everything emitted since the
    /// last drain, in order.
    pub(crate) fn drain_emits(&self) -> Result<Vec<Map<String, Value>>, MagError> {
        self.kernel.borrow_mut().drain_emits().map_err(graph)
    }

    /// The Lua state node code runs in, for tests that reach it directly.
    /// Not every test target does.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn work_lua(&self) -> &mlua::Lua {
        &self.lua
    }
}

#[test]
fn work_host_leaves_text_model_prompt_and_turn_to_config() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = tempfile::tempdir().unwrap();
    let bridge = WorkBridge::load(
        &manifest.join("lua/mag-kernel/work-host.lua"),
        &[manifest.join("../../lua")],
        data.path().display().to_string(),
    )
    .unwrap();
    let registry = shipped().unwrap();
    assert_eq!(
        registry.send("model-prompt"),
        Some("graph.node.model_prompt")
    );
    assert!(!bridge.has_factory("model-prompt").unwrap());
    assert_eq!(registry.send("model-turn"), Some("mag.model_turn"));
    assert!(!bridge.has_factory("model-turn").unwrap());
    for factory in [
        "llm",
        "structured-output",
        "structured-turn",
        "structured-prompt",
    ] {
        assert!(bridge.has_factory(factory).unwrap(), "{factory}");
    }
}

#[test]
fn example_registry_loads_with_the_work_host() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = tempfile::tempdir().unwrap();
    let runtime = RustRuntime::load(
        &manifest.join("lua/mag-kernel/work-host.lua"),
        &[manifest.join("../../lua")],
        data.path().display().to_string(),
    )
    .unwrap();
    assert!(!runtime.registry_names().unwrap().is_empty());
}
