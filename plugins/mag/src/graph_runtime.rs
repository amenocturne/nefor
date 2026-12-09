//! What the plugin's dispatch loop drives: one graph runtime holding every
//! live run. Each binary supplies its own implementation; `runtime.rs` sees
//! only this trait.

use serde_json::{Map, Value};

use crate::error::MagError;
use crate::kernel::{ApplyOutcome, BeginRunOutcome, RunCompletion, RunMetadata, TeardownReason};

pub(crate) trait GraphRuntime {
    /// The name `mag.hello` advertises.
    fn kernel_name(&self) -> Option<String>;
    fn registry_names(&self) -> Result<Vec<String>, MagError>;
    /// Serializable factory declarations for MAG library validation.
    fn registry_contracts(&self) -> Result<Value, MagError>;
    /// What each factory's nodes mean for approval, by factory identity.
    fn registry_approvals(&self) -> Result<Value, MagError>;

    /// Creates a run context; beginning a run under another session reaps
    /// the previous session's contexts, whose ids come back in the outcome.
    fn begin_run_with_metadata(&self, run: RunMetadata<'_>) -> Result<BeginRunOutcome, MagError>;
    /// Validates a complete immutable program before any run exists.
    fn preflight_program(
        &self,
        initial: &Value,
        operations: &[Value],
    ) -> Result<ApplyOutcome, MagError>;
    /// Validates a program and its host binding for execution.
    fn preflight_execute(
        &self,
        initial: &Value,
        operations: &[Value],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError>;
    /// Applies a run's program as its first modification.
    fn start_bound_program(
        &self,
        run_id: &str,
        modification: &Value,
        operations: &[Value],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError>;
    /// Applies one program delta to a run.
    fn apply(&self, run_id: &str, modification: &Value) -> Result<ApplyOutcome, MagError>;
    /// Admits a host packet on a named input port.
    fn host_input(
        &self,
        run_id: &str,
        session_id: &str,
        binding: &str,
        port: &str,
        packet: &Value,
    ) -> Result<ApplyOutcome, MagError>;
    fn steer_run(&self, run_id: &str, actor_id: &str, message: &Value) -> Result<bool, MagError>;
    /// Hands a live actor its owner's result as a firing of its own.
    fn resume_actor(&self, run_id: &str, actor_id: &str, message: &Value)
        -> Result<bool, MagError>;
    /// Reaps the run's live actors with `reason` and drops the context.
    /// False when no live context existed.
    fn end_run(&self, run_id: &str, reason: TeardownReason) -> Result<bool, MagError>;
    /// The live run ids, sorted.
    fn run_ids(&self) -> Result<Vec<String>, MagError>;

    fn fail_output(&self, run_id: &str) -> Result<bool, MagError>;
    /// The run's newest persisted output, after deferred feedback flushed.
    fn output_evidence(&self, run_id: &str) -> Result<RunCompletion, MagError>;
    fn output_failed(&self, run_id: &str) -> Result<bool, MagError>;
    /// Gracefully interrupts a run's in-flight work; returns how many
    /// requests settled.
    fn interrupt_run(&self, run_id: &str, failure: &str) -> Result<u64, MagError>;

    /// A correlated observation (a provider stream event); the owning run.
    fn bus_observation(
        &self,
        id: &str,
        operation: &str,
        binding: &str,
        value: &Value,
    ) -> Result<Option<String>, MagError>;
    /// A correlated capability response; the owning run.
    fn bus_response_with_tool_artifact(
        &self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<Option<String>, MagError>;
    fn bus_response(
        &self,
        id: &str,
        result: Option<&Value>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
    ) -> Result<Option<String>, MagError> {
        self.bus_response_with_tool_artifact(id, result, error, completion_delivery, None)
    }
    /// Persists a prepared write's slot and returns the owning run's stamped
    /// diagnostic, without emitting it.
    fn record_prepared_write(
        &self,
        id: &str,
        output: &Value,
    ) -> Result<Option<Map<String, Value>>, MagError>;
    /// A deferred workflow reply; the owning run.
    fn bus_deferred_reply(&self, reply: &Map<String, Value>) -> Result<Option<String>, MagError>;

    /// Takes a run's completion, once.
    fn take_run_complete(&self, run_id: &str) -> Result<Option<RunCompletion>, MagError>;
    /// Takes a run's unhandled failure, once.
    fn take_run_failed(&self, run_id: &str) -> Result<Option<String>, MagError>;

    /// A conversation or compaction event: the runs whose work claimed it.
    fn canonical_event(
        &self,
        source: &str,
        body: &Map<String, Value>,
    ) -> Result<Vec<String>, MagError>;
    /// Writes deferred feedback whose hand-off fell back; true when any was
    /// pending.
    fn pump_feedback_artifacts(&self) -> Result<bool, MagError>;
    /// Moves compaction forward, then hands over everything emitted since the
    /// last drain, in order.
    fn drain_emits(&self) -> Result<Vec<Map<String, Value>>, MagError>;

    /// The Lua state node code runs in, for tests that reach it directly.
    /// Not every test target does.
    #[cfg(test)]
    #[allow(dead_code)]
    fn work_lua(&self) -> &mlua::Lua;
}
