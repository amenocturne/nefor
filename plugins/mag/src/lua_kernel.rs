//! The Lua MAG kernel (`lua/mag-kernel/init.lua`) behind [`GraphRuntime`]:
//! the whole graph runtime runs in one Lua VM, and this host forwards each
//! call to the kernel table's function of the same name. Emitted bodies land
//! on the VM's `nefor.emit` queue, drained by `drain_emits`.

use std::path::{Path, PathBuf};

use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use serde_json::{Map, Value as JsonValue};

use crate::error::MagError;
use crate::graph_runtime::GraphRuntime;
use crate::kernel::{
    load_entry, ApplyOutcome, BeginRunOutcome, RunCompletion, RunMetadata, TeardownReason,
    EMIT_QUEUE,
};

/// Owns the Lua VM and the kernel table it produced.
///
/// Kept alive for the whole session: the VM is the kernel's entire world
/// (per the actor model), so dropping it would tear the kernel down.
pub(crate) struct LuaHost {
    kernel: Table,
    lua: Lua,
}

impl LuaHost {
    /// Read, evaluate, and hold the kernel at `path`.
    ///
    /// `lua_trees` is the caller's ordered list of shared Lua roots, searched
    /// after the kernel directory. `data_root` supplies `nefor.fs.data_root()`.
    /// `sessions_root` is selected by the caller and exposed to the kernel via
    /// `nefor.fs.sessions_root()`; fixtures without persistence pass `None`.
    ///
    /// The chunk is expected to return a table (the kernel). Anything else is
    /// a [`MagError::KernelNotTable`]. The kernel may call `nefor.log(msg)`
    /// during load; those messages route to the plugin's tracing subscriber
    /// (stderr), never stdout — stdout is the NCP wire.
    pub(crate) fn load_kernel(
        path: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
        sessions_root: Option<String>,
    ) -> Result<Self, MagError> {
        let (lua, kernel) = load_entry(path, lua_trees, data_root, sessions_root)?;
        let name = kernel_name(&kernel);
        tracing::info!(kernel = %name.as_deref().unwrap_or("<unnamed>"), "mag kernel loaded");

        Ok(LuaHost { kernel, lua })
    }

    fn preflight(
        &self,
        initial: &JsonValue,
        operations: &[JsonValue],
        execution: bool,
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        let initial = self.lua.to_value(initial)?;
        let operations = self.lua.to_value(operations)?;
        let f: Function = self.kernel.get("preflight_program")?;
        let res: Table = f.call::<Table>((initial, operations, execution, binding))?;
        apply_outcome(&res)
    }
}

impl GraphRuntime for LuaHost {
    /// The kernel table's `name` field, if it exposed one.
    fn kernel_name(&self) -> Option<String> {
        kernel_name(&self.kernel)
    }

    /// The names of the factories the kernel's registry knows — the source of
    /// truth the control plane validates reasoner types against (replaces the
    /// lead's hand-synced allowlist). Empty when the kernel predates the
    /// `registry_names` surface.
    fn registry_names(&self) -> Result<Vec<String>, MagError> {
        let f: Option<Function> = self.kernel.get("registry_names")?;
        match f {
            Some(f) => Ok(f.call::<Vec<String>>(())?),
            None => Ok(Vec::new()),
        }
    }

    /// What each factory's nodes mean for approval, by factory identity: the
    /// factories' own declarations, passed through as plain data.
    fn registry_approvals(&self) -> Result<JsonValue, MagError> {
        let f: Function = self.kernel.get("registry_approvals")?;
        let value: Value = f.call(())?;
        let mut approvals: JsonValue = self.lua.from_value(value)?;
        approvals.sort_all_objects();
        Ok(approvals)
    }

    /// Serializable factory declarations for MAG library validation. This is
    /// plain immutable data: no Lua constructor or other runtime capability
    /// crosses the evaluation boundary.
    fn registry_contracts(&self) -> Result<JsonValue, MagError> {
        let f: Option<Function> = self.kernel.get("registry_contracts")?;
        match f {
            Some(f) => {
                let value: Value = f.call(self.lua.array_metatable())?;
                let mut contracts: JsonValue = self.lua.from_value(value)?;
                // Lua table iteration order varies across VMs. Materialize the
                // same host input bytes for the same registry in every process.
                contracts.sort_all_objects();
                Ok(contracts)
            }
            None => Ok(JsonValue::Array(Vec::new())),
        }
    }

    fn begin_run_with_metadata(&self, run: RunMetadata<'_>) -> Result<BeginRunOutcome, MagError> {
        let meta = self.lua.create_table()?;
        meta.set("run_id", run.run_id)?;
        meta.set("run_name", run.run_name)?;
        if let Some(id) = run.parent_run_id {
            meta.set("parent_run_id", id)?;
        }
        if let Some(s) = run.session_id {
            meta.set("session_id", s)?;
        }
        if let Some(p) = run.principal {
            meta.set("principal", p)?;
        }
        if let Some(id) = run.conversation_id {
            meta.set("conversation_id", id)?;
        }
        if let Some(snapshot) = run.model_snapshot {
            meta.set("model_snapshot", self.lua.to_value(snapshot)?)?;
        }
        let f: Function = self.kernel.get("begin_run")?;
        let res: Table = f.call::<Table>(meta)?;
        Ok(BeginRunOutcome {
            ok: res.get::<Option<bool>>("ok")?.unwrap_or(false),
            error: res.get::<Option<String>>("error")?,
            reaped: res
                .get::<Option<Vec<String>>>("reaped")?
                .unwrap_or_default(),
        })
    }

    /// Apply a program's initial modification through the run's fold. Actors
    /// register at apply and construct lazily at their first satisfied input
    /// contract, so a synchronous program runs to completion inside this call;
    /// an async one (a provider round-trip pending) progresses via
    /// [`LuaHost::bus_response`].
    fn preflight_program(
        &self,
        initial: &JsonValue,
        operations: &[JsonValue],
    ) -> Result<ApplyOutcome, MagError> {
        self.preflight(initial, operations, false, None)
    }

    fn preflight_execute(
        &self,
        initial: &JsonValue,
        operations: &[JsonValue],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        self.preflight(initial, operations, true, binding)
    }

    fn start_bound_program(
        &self,
        run_id: &str,
        modification: &JsonValue,
        operations: &[JsonValue],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        let mod_val = self.lua.to_value(modification)?;
        let operations = self.lua.to_value(operations)?;
        let f: Function = self.kernel.get("start")?;
        let res: Table = f.call::<Table>((run_id, mod_val, operations, binding))?;
        apply_outcome(&res)
    }

    /// Apply one graph modification directly through a run's fold — the control
    /// plane's direct kernel op (docs/ir.md, "Kernel operations": modifications
    /// reach `actors`/`kills`/`messages` through the fold, and "the control
    /// plane reaches them directly"). The mid-run kill surface uses it: a
    /// `{ kills = [...] }` modification unroutes the target, hands it its final
    /// kill message (the factory's abort envelope reaches the bus), and drops
    /// its correlations. Returns the fold's verbatim `{ ok, error }`.
    fn apply(&self, run_id: &str, modification: &JsonValue) -> Result<ApplyOutcome, MagError> {
        let mod_val = self.lua.to_value(modification)?;
        let f: Function = self.kernel.get("apply")?;
        let res: Table = f.call::<Table>((run_id, mod_val))?;
        apply_outcome(&res)
    }

    fn host_input(
        &self,
        run_id: &str,
        session_id: &str,
        binding: &str,
        port: &str,
        packet: &JsonValue,
    ) -> Result<ApplyOutcome, MagError> {
        let packet = self.lua.to_value(packet)?;
        let f: Function = self.kernel.get("host_input")?;
        let res: Table = f.call((run_id, session_id, binding, port, packet))?;
        apply_outcome(&res)
    }

    fn steer_run(
        &self,
        run_id: &str,
        actor_id: &str,
        message: &JsonValue,
    ) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("steer_run")?;
        let message = self.lua.to_value(message)?;
        Ok(f.call::<bool>((run_id, actor_id, message))?)
    }

    fn resume_actor(
        &self,
        run_id: &str,
        actor_id: &str,
        message: &JsonValue,
    ) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("resume_actor")?;
        let message = self.lua.to_value(message)?;
        Ok(f.call::<bool>((run_id, actor_id, message))?)
    }

    /// End a run: the kernel reaps the context's live actors through the fold
    /// (kill handlers run — abort/cancel envelopes land on the emit queue; the
    /// caller drains them) and drops the context. The reason stamps every
    /// `mag.actor_killed` the teardown emits, so consumers can tell a
    /// completed run's bookkeeping sweep from a real termination
    /// (docs/actor-model.md, Kill reasons). Returns whether a live context
    /// existed.
    fn end_run(&self, run_id: &str, reason: TeardownReason) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("end_run")?;
        Ok(f.call::<bool>((run_id, reason.as_str()))?)
    }

    fn run_ids(&self) -> Result<Vec<String>, MagError> {
        let f: Function = self.kernel.get("run_ids")?;
        Ok(f.call(())?)
    }

    fn fail_output(&self, run_id: &str) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("fail_output")?;
        Ok(f.call(run_id)?)
    }

    fn output_evidence(&self, run_id: &str) -> Result<RunCompletion, MagError> {
        let f: Function = self.kernel.get("output_evidence")?;
        let path: Option<String> = f.call(run_id)?;
        Ok(RunCompletion {
            persisted: path.is_some(),
            output_path: path,
            result: None,
            image_references: None,
        })
    }

    fn output_failed(&self, run_id: &str) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("output_failed")?;
        Ok(f.call(run_id)?)
    }

    /// Interrupt a live run's in-flight work. Two shapes selected by
    /// `terminate`:
    /// Gracefully settle every in-flight capability correlation as an
    /// interrupted reply and emit one `tool.cancel` for each. The failures
    /// route through normal actor paths, so the run remains alive and may wind
    /// down to a final answer. Terminating sub-runs use [`LuaHost::end_run`]
    /// directly; actor reaping owns their cancellation.
    fn interrupt_run(&self, run_id: &str, failure: &str) -> Result<u64, MagError> {
        let f: Function = self.kernel.get("interrupt_run")?;
        let res: Table = f.call::<Table>((run_id, failure))?;
        Ok(res.get::<Option<u64>>("interrupted")?.unwrap_or(0))
    }

    fn bus_observation(
        &self,
        id: &str,
        operation: &str,
        binding: &str,
        value: &JsonValue,
    ) -> Result<Option<String>, MagError> {
        let observation = self.lua.create_table()?;
        observation.set("id", id)?;
        observation.set("operation", operation)?;
        observation.set("binding", binding)?;
        observation.set("value", self.lua.to_value(value)?)?;
        let f: Function = self.kernel.get("bus_observation")?;
        Ok(f.call::<Option<String>>(observation)?)
    }

    fn bus_response_with_tool_artifact(
        &self,
        id: &str,
        result: Option<&JsonValue>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
        artifact: Option<&str>,
    ) -> Result<Option<String>, MagError> {
        let resp = self.lua.create_table()?;
        resp.set("id", id)?;
        resp.set("full_tool_output_path", artifact)?;
        if let Some(r) = result {
            resp.set("result", self.lua.to_value(r)?)?;
        }
        if let Some(e) = error {
            resp.set("error", e)?;
        }
        if let Some(delivery) = completion_delivery {
            resp.set("completion_delivery", delivery)?;
        }
        let f: Function = self.kernel.get("bus_response")?;
        Ok(f.call::<Option<String>>(resp)?)
    }

    fn record_prepared_write(
        &self,
        id: &str,
        output: &JsonValue,
    ) -> Result<Option<Map<String, JsonValue>>, MagError> {
        let f: Function = self.kernel.get("record_prepared_write")?;
        let event: Option<Table> = f.call((id, self.lua.to_value(output)?))?;
        event
            .map(|event| {
                self.lua
                    .from_value(Value::Table(event))
                    .map_err(MagError::from)
            })
            .transpose()
    }

    fn bus_deferred_reply(
        &self,
        reply: &Map<String, JsonValue>,
    ) -> Result<Option<String>, MagError> {
        let f: Function = self.kernel.get("bus_deferred_reply")?;
        Ok(f.call::<Option<String>>(self.lua.to_value(reply)?)?)
    }

    /// Take a run's completion signal, if that run has finished.
    /// One-shot: clears the slot.
    fn take_run_complete(&self, run_id: &str) -> Result<Option<RunCompletion>, MagError> {
        let f: Option<Function> = self.kernel.get("take_run_complete")?;
        let f = match f {
            Some(f) => f,
            None => return Ok(None),
        };
        let rc: Option<Table> = f.call::<Option<Table>>(run_id)?;
        match rc {
            None => Ok(None),
            Some(t) => {
                let result = match t.get::<Value>("result")? {
                    Value::Nil => None,
                    v => Some(self.lua.from_value(v)?),
                };
                Ok(Some(RunCompletion {
                    output_path: t.get::<Option<String>>("output_path")?,
                    persisted: t.get::<Option<bool>>("persisted")?.unwrap_or(false),
                    result,
                    image_references: match t.get::<Value>("image_references")? {
                        Value::Nil => None,
                        v => Some(self.lua.from_value(v)?),
                    },
                }))
            }
        }
    }

    /// Take a run's unhandled-failure signal, if an actor failure escalated to
    /// a run failure (an unrouted failure tag — routing.lua apply_completion →
    /// `mag.run_failed`). One-shot: clears the slot. Returns the failure detail
    /// the run's terminal reply surfaces.
    fn take_run_failed(&self, run_id: &str) -> Result<Option<String>, MagError> {
        let f: Option<Function> = self.kernel.get("take_run_failed")?;
        let f = match f {
            Some(f) => f,
            None => return Ok(None),
        };
        let rf: Option<Table> = f.call::<Option<Table>>(run_id)?;
        match rf {
            None => Ok(None),
            Some(t) => {
                let error = t
                    .get::<Option<String>>("error")?
                    .unwrap_or_else(|| "mag run failed".into());
                Ok(Some(error))
            }
        }
    }

    /// Drain everything the kernel emitted since the last drain (bus + lifecycle
    /// events), converting each to an NCP event body. The queue is reset atomically.
    fn canonical_event(
        &self,
        source: &str,
        body: &Map<String, JsonValue>,
    ) -> Result<Vec<String>, MagError> {
        let f: Function = self.kernel.get("canonical_event")?;
        Ok(f.call((source, self.lua.to_value(body)?))?)
    }

    fn pump_feedback_artifacts(&self) -> Result<bool, MagError> {
        let pump: Option<Function> = self.kernel.get("pump_feedback_artifacts")?;
        match pump {
            Some(pump) => Ok(pump.call(())?),
            None => Ok(false),
        }
    }

    fn drain_emits(&self) -> Result<Vec<Map<String, JsonValue>>, MagError> {
        let pump: Option<Function> = self.kernel.get("pump_commands")?;
        if let Some(pump) = pump {
            pump.call::<()>(())?;
        }
        let queue: Table = self.lua.globals().get(EMIT_QUEUE)?;
        let mut out = Vec::new();
        for item in queue.clone().sequence_values::<Value>() {
            let v = item?;
            let json: JsonValue = self.lua.from_value(v)?;
            if let JsonValue::Object(map) = json {
                out.push(map);
            }
        }
        // Reset to a fresh array so the next drain starts empty.
        self.lua
            .globals()
            .set(EMIT_QUEUE, self.lua.create_table()?)?;
        Ok(out)
    }

    #[cfg(test)]
    fn work_lua(&self) -> &Lua {
        &self.lua
    }
}

/// Read `{ ok, error }` off a fold-result table.
fn apply_outcome(res: &Table) -> Result<ApplyOutcome, MagError> {
    Ok(ApplyOutcome {
        ok: res.get::<Option<bool>>("ok")?.unwrap_or(false),
        error: res.get::<Option<String>>("error")?,
    })
}

/// Read the `name` field off a kernel table, tolerating its absence or a
/// non-string value.
fn kernel_name(kernel: &Table) -> Option<String> {
    kernel.get::<Option<String>>("name").ok().flatten()
}
