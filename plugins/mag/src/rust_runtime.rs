//! The Rust graph runtime: the run lifecycle in [`Kernel`] over the Lua work
//! host in [`WorkBridge`], behind [`GraphRuntime`].

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::error::MagError;
use crate::graph::kernel::{FsSink, Kernel, Persistence};
use crate::graph::registry::Registry;
use crate::graph::run::RunError;
use crate::graph_runtime::GraphRuntime;
use crate::kernel::{ApplyOutcome, BeginRunOutcome, RunCompletion, RunMetadata, TeardownReason};
use crate::work_bridge::WorkBridge;

/// The registry of `nodes.json`, built once per process.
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
    /// Arrival artifacts land under `sessions_root` when one is given.
    pub(crate) fn load(
        entry: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
        sessions_root: Option<String>,
    ) -> Result<Self, MagError> {
        let bridge = WorkBridge::load(entry, lua_trees, data_root, sessions_root.clone())?;
        let name = bridge.name();
        tracing::info!(entry = %name.as_deref().unwrap_or("<unnamed>"), "mag work host loaded");
        #[cfg(test)]
        let lua = bridge.lua().clone();
        let persistence = Persistence {
            sink: Box::new(FsSink),
            sessions_root,
        };
        let kernel = Kernel::new(shipped()?, bridge, Rc::new(now_ms), Some(persistence));
        Ok(Self {
            name,
            kernel: RefCell::new(kernel),
            #[cfg(test)]
            lua,
        })
    }
}

impl GraphRuntime for RustRuntime {
    /// The work host entry's name.
    fn kernel_name(&self) -> Option<String> {
        self.name.clone()
    }

    fn registry_names(&self) -> Result<Vec<String>, MagError> {
        Ok(self.kernel.borrow().registry_names())
    }

    fn registry_contracts(&self) -> Result<Value, MagError> {
        Ok(self.kernel.borrow().registry_contracts())
    }

    fn registry_approvals(&self) -> Result<Value, MagError> {
        Ok(self.kernel.borrow().registry_approvals())
    }

    fn begin_run_with_metadata(&self, run: RunMetadata<'_>) -> Result<BeginRunOutcome, MagError> {
        Ok(self.kernel.borrow_mut().begin_run_with_metadata(run))
    }

    fn preflight_program(
        &self,
        initial: &Value,
        operations: &[Value],
    ) -> Result<ApplyOutcome, MagError> {
        Ok(self.kernel.borrow().preflight_program(initial, operations))
    }

    fn preflight_execute(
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

    fn start_bound_program(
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

    fn apply(&self, run_id: &str, modification: &Value) -> Result<ApplyOutcome, MagError> {
        self.kernel
            .borrow_mut()
            .apply(run_id, modification)
            .map_err(graph)
    }

    fn host_input(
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

    fn steer_run(&self, run_id: &str, actor_id: &str, message: &Value) -> Result<bool, MagError> {
        self.kernel
            .borrow_mut()
            .steer_run(run_id, actor_id, message)
            .map_err(graph)
    }

    fn resume_actor(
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

    fn end_run(&self, run_id: &str, reason: TeardownReason) -> Result<bool, MagError> {
        Ok(self.kernel.borrow_mut().end_run(run_id, reason))
    }

    fn run_ids(&self) -> Result<Vec<String>, MagError> {
        Ok(self.kernel.borrow().run_ids())
    }

    fn fail_output(&self, run_id: &str) -> Result<bool, MagError> {
        Ok(self.kernel.borrow_mut().fail_output(run_id))
    }

    fn output_evidence(&self, run_id: &str) -> Result<RunCompletion, MagError> {
        Ok(self.kernel.borrow_mut().output_evidence(run_id))
    }

    fn output_failed(&self, run_id: &str) -> Result<bool, MagError> {
        Ok(self.kernel.borrow().output_failed(run_id))
    }

    fn interrupt_run(&self, run_id: &str, failure: &str) -> Result<u64, MagError> {
        self.kernel
            .borrow_mut()
            .interrupt_run(run_id, failure)
            .map_err(graph)
    }

    fn bus_observation(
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

    fn bus_response_with_tool_artifact(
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

    fn record_prepared_write(
        &self,
        id: &str,
        output: &Value,
    ) -> Result<Option<Map<String, Value>>, MagError> {
        self.kernel
            .borrow_mut()
            .record_prepared_write(id, output)
            .map_err(graph)
    }

    fn bus_deferred_reply(&self, reply: &Map<String, Value>) -> Result<Option<String>, MagError> {
        self.kernel
            .borrow_mut()
            .bus_deferred_reply(reply)
            .map_err(graph)
    }

    fn take_run_complete(&self, run_id: &str) -> Result<Option<RunCompletion>, MagError> {
        Ok(self.kernel.borrow_mut().take_run_complete(run_id))
    }

    fn take_run_failed(&self, run_id: &str) -> Result<Option<String>, MagError> {
        Ok(self.kernel.borrow_mut().take_run_failed(run_id))
    }

    fn canonical_event(
        &self,
        source: &str,
        body: &Map<String, Value>,
    ) -> Result<Vec<String>, MagError> {
        self.kernel
            .borrow_mut()
            .canonical_event(source, body)
            .map_err(graph)
    }

    fn pump_feedback_artifacts(&self) -> Result<bool, MagError> {
        Ok(self.kernel.borrow_mut().pump_feedback_artifacts())
    }

    fn drain_emits(&self) -> Result<Vec<Map<String, Value>>, MagError> {
        self.kernel.borrow_mut().drain_emits().map_err(graph)
    }

    #[cfg(test)]
    fn work_lua(&self) -> &mlua::Lua {
        &self.lua
    }
}
