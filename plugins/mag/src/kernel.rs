// Embedded Lua VM that hosts the MAG kernel.
//
// The kernel proper (actor inventory, lazy construction, routing, the fold
// over graph modifications) is Lua-hosted — see
// `plugins/mag/docs/actor-model.md` and `docs/ir.md`. This module is the
// Rust host: it creates the VM, installs the native surface the kernel
// needs (log, json, fs, a millisecond clock, and a bus-emit queue), loads
// the kernel entry file, and drives the kernel's execute seams
// (`begin_run`, `start`, `bus_response`) from the plugin's dispatch loop.
//
// The bus seam is a queue, not an async callback: the kernel modules call
// `nefor.emit` synchronously from inside the fold (never a coroutine), so
// emitted bodies land on an in-VM array that the host drains after each
// kernel call and forwards to the NCP writer. This mirrors the nefor-tui
// plugin's emit-drain pattern.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::error::MagError;

/// Global Lua array `nefor.emit` appends to; drained by [`LuaHost::drain_emits`].
const EMIT_QUEUE: &str = "__mag_emit_queue";

/// The fold's verdict on one applied modification (`{ ok, error }` from the
/// kernel's `start` / `apply` seams).
#[derive(Debug, Clone)]
pub struct ApplyOutcome {
    pub ok: bool,
    pub error: Option<String>,
}

/// `begin_run`'s verdict: whether the run context was created, plus the ids
/// of stale runs the kernel reaped at the session boundary (contexts left by
/// a previous session's never-terminated runs) — the host fails their
/// still-pending execute replies.
#[derive(Debug, Clone)]
pub struct BeginRunOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub reaped: Vec<String>,
}

pub struct RunMetadata<'a> {
    pub run_id: &'a str,
    pub run_name: &'a str,
    pub session_id: Option<&'a str>,
    pub principal: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
    pub model_snapshot: Option<&'a ExecutionModelSnapshot>,
    pub parent_run_id: Option<&'a str>,
}

// Serde's JsonValue otherwise accepts a missing field as null.
fn required_compaction_policy<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<JsonValue, D::Error> {
    JsonValue::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionResolvedModel {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Map<String, JsonValue>>,
    #[serde(deserialize_with = "required_compaction_policy")]
    pub compaction_policy: JsonValue,
}

impl ExecutionResolvedModel {
    fn validate(self, field: &str) -> Result<Self, String> {
        if self.provider.is_empty() {
            return Err(format!("{field}.provider must be a non-empty string"));
        }
        if self.model.is_empty() {
            return Err(format!("{field}.model must be a non-empty string"));
        }
        if self.reasoning_effort.as_deref() == Some("") {
            return Err(format!(
                "{field}.reasoning_effort must be a non-empty string when present"
            ));
        }
        let policy = &self.compaction_policy;
        let Some(fields) = policy.as_object() else {
            return Err(format!(
                "{field}.compaction_policy must be an explicit policy object"
            ));
        };
        if fields.len() == 1 && fields.get("kind") == Some(&JsonValue::String("Disabled".into())) {
            return Ok(self);
        }
        {
            let soft = fields.get("soft_percent").and_then(JsonValue::as_f64);
            let step = fields.get("step_percent").and_then(JsonValue::as_f64);
            let hard = fields.get("hard_percent").and_then(JsonValue::as_f64);
            let valid = match (soft, step, hard) {
                (Some(soft), Some(step), Some(hard)) => {
                    fields.len() == 3
                        && soft.is_finite()
                        && step.is_finite()
                        && hard.is_finite()
                        && soft > 0.0
                        && soft < hard
                        && hard <= 100.0
                        && step > 0.0
                }
                _ => false,
            };
            if !valid {
                return Err(format!(
                    "{field}.compaction_policy requires finite 0 < soft_percent < hard_percent <= 100 and step_percent > 0"
                ));
            }
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionModelSnapshot {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Map<String, JsonValue>>,
    #[serde(deserialize_with = "required_compaction_policy")]
    pub compaction_policy: JsonValue,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, ExecutionResolvedModel>,
}

impl ExecutionModelSnapshot {
    pub fn validate(self) -> Result<Self, String> {
        ExecutionResolvedModel {
            provider: self.provider.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            provider_options: self.provider_options.clone(),
            compaction_policy: self.compaction_policy.clone(),
        }
        .validate("model_snapshot")?;
        for (name, model) in &self.profiles {
            if name.is_empty() {
                return Err("model_snapshot.profiles keys must be non-empty strings".to_owned());
            }
            model
                .clone()
                .validate(&format!("model_snapshot.profiles[{name:?}]"))?;
        }
        Ok(self)
    }
}

/// Why a run context is torn down. Threaded through `end_run` onto every
/// `mag.actor_killed` the teardown emits — display semantics for consumers
/// (a completed run's sweep must not read as death), not mechanics: kill
/// handlers run and abort envelopes flush identically for every reason.
/// The kernel's fourth reason, `reaped` (session-boundary sweep), is minted
/// Lua-side inside `begin_run` and never passes through here.
#[derive(Debug, Clone, Copy)]
pub enum TeardownReason {
    RunComplete,
    RunFailed,
    Killed,
}

impl TeardownReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::RunComplete => "run_complete",
            Self::RunFailed => "run_failed",
            Self::Killed => "killed",
        }
    }
}

/// A run's terminal signal, surfaced from the sink through the kernel
/// (`mag.run_complete`). Carries the sink's final result INLINE plus the
/// persisted output path: the terminal reply is the one place the control
/// plane consumes the result itself (the lead relays it to the model), so
/// the result rides here; everything mid-run stays paths-only (docs/ir.md).
#[derive(Debug, Clone)]
pub struct RunCompletion {
    pub output_path: Option<String>,
    pub persisted: bool,
    pub result: Option<JsonValue>,
    pub image_references: Option<JsonValue>,
}

/// Owns the Lua VM and the kernel table it produced.
///
/// Kept alive for the whole session: the VM is the kernel's entire world
/// (per the actor model), so dropping it would tear the kernel down.
pub struct LuaHost {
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
    pub fn load_kernel(
        path: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
        sessions_root: Option<String>,
    ) -> Result<Self, MagError> {
        let source = std::fs::read_to_string(path).map_err(|source| MagError::KernelRead {
            path: path.display().to_string(),
            source,
        })?;

        let lua = Lua::new();
        install_nefor(&lua, data_root, sessions_root)?;
        if let Some(dir) = path.parent() {
            set_kernel_path(&lua, dir, lua_trees)?;
        }

        let chunk_name = format!("@{}", path.display());
        let value: Value = lua.load(&source).set_name(chunk_name.as_str()).eval()?;

        let kernel = match value {
            Value::Table(t) => t,
            other => {
                return Err(MagError::KernelNotTable {
                    path: path.display().to_string(),
                    got: other.type_name().to_string(),
                });
            }
        };

        let name = kernel_name(&kernel);
        tracing::info!(kernel = %name.as_deref().unwrap_or("<unnamed>"), "mag kernel loaded");

        Ok(LuaHost { kernel, lua })
    }

    /// The kernel table's `name` field, if it exposed one.
    pub fn kernel_name(&self) -> Option<String> {
        kernel_name(&self.kernel)
    }

    /// The names of the factories the kernel's registry knows — the source of
    /// truth the control plane validates reasoner types against (replaces the
    /// lead's hand-synced allowlist). Empty when the kernel predates the
    /// `registry_names` surface.
    pub fn registry_names(&self) -> Result<Vec<String>, MagError> {
        let f: Option<Function> = self.kernel.get("registry_names")?;
        match f {
            Some(f) => Ok(f.call::<Vec<String>>(())?),
            None => Ok(Vec::new()),
        }
    }

    /// What each factory's nodes mean for approval, by factory identity: the
    /// factories' own declarations, passed through as plain data.
    pub fn registry_approvals(&self) -> Result<JsonValue, MagError> {
        let f: Function = self.kernel.get("registry_approvals")?;
        let value: Value = f.call(())?;
        let mut approvals: JsonValue = self.lua.from_value(value)?;
        approvals.sort_all_objects();
        Ok(approvals)
    }

    /// Serializable factory declarations for MAG library validation. This is
    /// plain immutable data: no Lua constructor or other runtime capability
    /// crosses the evaluation boundary.
    pub fn registry_contracts(&self) -> Result<JsonValue, MagError> {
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

    /// Create the run's kernel context (inventory, router, modlog, observer)
    /// and emit `mag.run_started`. Run identity is injected, never ambient
    /// (docs/ir.md). The outcome carries the stale run ids the kernel reaped
    /// at the session boundary; a duplicate live `run_id` rejects.
    #[cfg(all(test, feature = "full-tests"))]
    pub fn begin_run(
        &self,
        run_id: &str,
        run_name: &str,
        session_id: Option<&str>,
    ) -> Result<BeginRunOutcome, MagError> {
        self.begin_run_with_metadata(RunMetadata {
            run_id,
            run_name,
            session_id,
            principal: None,
            conversation_id: None,
            model_snapshot: None,
            parent_run_id: None,
        })
    }

    pub fn begin_run_with_metadata(
        &self,
        run: RunMetadata<'_>,
    ) -> Result<BeginRunOutcome, MagError> {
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
    pub fn preflight_program(
        &self,
        initial: &JsonValue,
        operations: &[JsonValue],
    ) -> Result<ApplyOutcome, MagError> {
        self.preflight(initial, operations, false, None)
    }

    pub fn preflight_execute(
        &self,
        initial: &JsonValue,
        operations: &[JsonValue],
        binding: Option<&str>,
    ) -> Result<ApplyOutcome, MagError> {
        self.preflight(initial, operations, true, binding)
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

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn start(&self, run_id: &str, modification: &JsonValue) -> Result<ApplyOutcome, MagError> {
        self.start_program(run_id, modification, &[])
    }

    #[cfg(test)]
    pub fn start_program(
        &self,
        run_id: &str,
        modification: &JsonValue,
        operations: &[JsonValue],
    ) -> Result<ApplyOutcome, MagError> {
        self.start_bound_program(run_id, modification, operations, None)
    }

    pub fn start_bound_program(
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
    pub fn apply(&self, run_id: &str, modification: &JsonValue) -> Result<ApplyOutcome, MagError> {
        let mod_val = self.lua.to_value(modification)?;
        let f: Function = self.kernel.get("apply")?;
        let res: Table = f.call::<Table>((run_id, mod_val))?;
        apply_outcome(&res)
    }

    pub fn host_input(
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

    pub fn steer_run(
        &self,
        run_id: &str,
        actor_id: &str,
        message: &JsonValue,
    ) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("steer_run")?;
        let message = self.lua.to_value(message)?;
        Ok(f.call::<bool>((run_id, actor_id, message))?)
    }

    pub fn resume_actor(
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
    pub fn end_run(&self, run_id: &str, reason: TeardownReason) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("end_run")?;
        Ok(f.call::<bool>((run_id, reason.as_str()))?)
    }

    pub fn run_ids(&self) -> Result<Vec<String>, MagError> {
        let f: Function = self.kernel.get("run_ids")?;
        Ok(f.call(())?)
    }

    pub fn fail_output(&self, run_id: &str) -> Result<bool, MagError> {
        let f: Function = self.kernel.get("fail_output")?;
        Ok(f.call(run_id)?)
    }

    pub fn output_evidence(&self, run_id: &str) -> Result<RunCompletion, MagError> {
        let f: Function = self.kernel.get("output_evidence")?;
        let path: Option<String> = f.call(run_id)?;
        Ok(RunCompletion {
            persisted: path.is_some(),
            output_path: path,
            result: None,
            image_references: None,
        })
    }

    pub fn output_failed(&self, run_id: &str) -> Result<bool, MagError> {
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
    pub fn interrupt_run(&self, run_id: &str, failure: &str) -> Result<u64, MagError> {
        let f: Function = self.kernel.get("interrupt_run")?;
        let res: Table = f.call::<Table>((run_id, failure))?;
        Ok(res.get::<Option<u64>>("interrupted")?.unwrap_or(0))
    }

    pub fn bus_observation(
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

    /// Deliver a correlated capability response (tool.result-shaped) back to
    /// the requesting actor, advancing any deferred activation it unblocks.
    /// Correlation ids are run-scoped, so the kernel dispatches to the owning
    /// run context and returns its run_id — the caller settles exactly that
    /// run. `None` means the id names no open correlation of ours.
    pub fn bus_response(
        &self,
        id: &str,
        result: Option<&JsonValue>,
        error: Option<&str>,
        completion_delivery: Option<&str>,
    ) -> Result<Option<String>, MagError> {
        self.bus_response_with_tool_artifact(id, result, error, completion_delivery, None)
    }

    pub(crate) fn bus_response_with_tool_artifact(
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

    pub(crate) fn bus_deferred_reply(
        &self,
        reply: &Map<String, JsonValue>,
    ) -> Result<Option<String>, MagError> {
        let f: Function = self.kernel.get("bus_deferred_reply")?;
        Ok(f.call::<Option<String>>(self.lua.to_value(reply)?)?)
    }

    /// Take a run's completion signal, if that run has finished.
    /// One-shot: clears the slot.
    pub fn take_run_complete(&self, run_id: &str) -> Result<Option<RunCompletion>, MagError> {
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
    pub fn take_run_failed(&self, run_id: &str) -> Result<Option<String>, MagError> {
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
    pub fn canonical_event(
        &self,
        source: &str,
        body: &Map<String, JsonValue>,
    ) -> Result<Vec<String>, MagError> {
        let f: Function = self.kernel.get("canonical_event")?;
        Ok(f.call((source, self.lua.to_value(body)?))?)
    }

    pub fn pump_feedback_artifacts(&self) -> Result<bool, MagError> {
        let pump: Option<Function> = self.kernel.get("pump_feedback_artifacts")?;
        match pump {
            Some(pump) => Ok(pump.call(())?),
            None => Ok(false),
        }
    }

    pub fn drain_emits(&self) -> Result<Vec<Map<String, JsonValue>>, MagError> {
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

/// Search kernel-local modules first, then the caller's Lua trees and their
/// `libs/` directories, then Lua's existing package path.
fn set_kernel_path(lua: &Lua, dir: &Path, lua_trees: &[PathBuf]) -> Result<(), MagError> {
    let package: Table = lua.globals().get("package")?;
    let current: String = package.get("path")?;

    let mut entries: Vec<String> = Vec::new();
    let kdir = dir.display().to_string();
    entries.push(format!("{kdir}/?.lua"));
    entries.push(format!("{kdir}/?/init.lua"));

    for tree in lua_trees {
        for base in [tree.clone(), tree.join("libs")] {
            let base = base.display().to_string();
            entries.push(format!("{base}/?.lua"));
            entries.push(format!("{base}/?/init.lua"));
        }
    }

    entries.push(current);
    package.set("path", entries.join(";"))?;
    Ok(())
}

/// Install the `nefor` global the kernel needs: `log`, `json`, `fs`, a
/// millisecond clock, and the bus-emit queue.
fn install_nefor(
    lua: &Lua,
    data_root: String,
    sessions_root: Option<String>,
) -> Result<(), MagError> {
    let nefor = lua.create_table()?;

    let log = lua.create_function(|_, msg: String| {
        tracing::info!(target: "mag::kernel", "{msg}");
        Ok(())
    })?;
    nefor.set("log", log)?;

    install_json(lua, &nefor)?;
    install_typed_json(lua, &nefor)?;
    install_semantic_type(lua, &nefor)?;
    install_fs(lua, &nefor, data_root, sessions_root)?;

    let now_ms = lua.create_function(|_, _: ()| {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(ms)
    })?;
    nefor.set("now_ms", now_ms)?;

    let opaque_id = lua.create_function(|_, _: ()| Ok(uuid::Uuid::new_v4().to_string()))?;
    nefor.set("opaque_id", opaque_id)?;

    // Bus-emit queue. `nefor.emit(body)` appends onto a global array the host
    // drains after each kernel call; the kernel's injected `bus_emit`/
    // `emit_event` seams call it synchronously from inside the fold.
    lua.globals().set(EMIT_QUEUE, lua.create_table()?)?;
    let emit = lua.create_function(|lua, body: Table| {
        let queue: Table = lua.globals().get(EMIT_QUEUE)?;
        let n = queue.raw_len();
        queue.raw_set(n + 1, body)?;
        Ok(())
    })?;
    nefor.set("emit", emit)?;

    lua.globals().set("nefor", nefor)?;
    Ok(())
}

/// Compiler-owned semantic descriptor operations used by runtime defensive
/// checks. Lua may inspect declaration syntax, but graph compatibility and
/// product coverage have exactly one implementation: `ConcreteType`.
fn install_semantic_type(lua: &Lua, nefor_tbl: &Table) -> Result<(), MagError> {
    let semantic_type = lua.create_table()?;
    let id = lua.create_function(|lua, descriptor: Value| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(descriptor.stable_id().to_string())
    })?;
    semantic_type.set("id", id)?;

    let constructor = lua.create_function(|lua, (descriptor, name): (Value, String)| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let mag::types::ConcreteType::Adt { constructors, .. } = &descriptor else {
            return Err(mlua::Error::runtime(
                "constructor lookup requires an ADT owner",
            ));
        };
        let payload = constructors
            .iter()
            .find(|candidate| candidate.name == name)
            .map(|candidate| &candidate.payload)
            .ok_or_else(|| {
                mlua::Error::runtime(format!("constructor {name:?} is not owned by this ADT"))
            })?;
        let result = serde_json::json!({
            "id": descriptor.constructor_id(&name)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?
                .as_str(),
            "payload": mag::json::concrete_type_to_json(payload)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?,
            "payload_id": payload.stable_id().as_str(),
        });
        lua.to_value(&result)
    })?;
    semantic_type.set("constructor", constructor)?;

    let validate_declarations = lua.create_function(|lua, declarations: Value| {
        let declarations: JsonValue = lua.from_value(declarations)?;
        let declarations = declarations
            .as_object()
            .ok_or_else(|| mlua::Error::runtime("semantic declarations must be an object"))?;
        for (id, descriptor) in declarations {
            let descriptor = mag::json::concrete_type_from_json(descriptor)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?;
            let actual = descriptor.stable_id();
            if actual.as_str() != id {
                return Err(mlua::Error::runtime(format!(
                    "semantic declaration key {id} does not match descriptor identity {actual}"
                )));
            }
        }
        Ok(true)
    })?;
    semantic_type.set("validate_declarations", validate_declarations)?;

    let accepts = lua.create_function(|lua, (target, source): (Value, Value)| {
        let target: JsonValue = lua.from_value(target)?;
        let source: JsonValue = lua.from_value(source)?;
        let target = mag::json::concrete_type_from_json(&target)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let source = mag::json::concrete_type_from_json(&source)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(target.accepts_edge_source(&source))
    })?;
    semantic_type.set("accepts", accepts)?;

    let validate_value = lua.create_function(|lua, (descriptor, value): (Value, Value)| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let schema = mag::schema::TypeSchema::from_concrete(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let value: JsonValue = lua.from_value(value)?;
        lua.to_value(&schema.validate_value(value))
    })?;
    semantic_type.set("validate_value", validate_value)?;

    let input_covered_by = lua.create_function(|lua, (target, sources): (Value, Value)| {
        let target: JsonValue = lua.from_value(target)?;
        let sources: JsonValue = lua.from_value(sources)?;
        let target = mag::json::concrete_type_from_json(&target)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let sources = sources
            .as_array()
            .ok_or_else(|| mlua::Error::runtime("semantic product sources must be a list"))?;
        let sources = sources
            .iter()
            .map(mag::json::concrete_type_from_json)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(target.input_is_covered_by(&sources))
    })?;
    semantic_type.set("input_covered_by", input_covered_by)?;
    nefor_tbl.set("semantic_type", semantic_type)?;
    Ok(())
}

/// Rust-owned strict JSON parsing plus MAG schema validation. Keeping parsing
/// and validation in one host call avoids Lua's empty-table array/object
/// ambiguity and ensures runtime acceptance uses the compiler's descriptor.
fn install_typed_json(lua: &Lua, nefor_tbl: &Table) -> Result<(), MagError> {
    let typed_json = lua.create_table()?;
    let validate = lua.create_function(|lua, (schema, source): (Value, String)| {
        let encoded: JsonValue = lua.from_value(schema)?;
        let schema: mag::schema::TypeSchema = serde_json::from_value(encoded)
            .map_err(|error| mlua::Error::runtime(format!("invalid MAG type schema: {error}")))?;
        let mut validation =
            serde_json::to_value(schema.validate_json(&source)).map_err(mlua::Error::external)?;
        if let Err(error) = serde_json::from_str::<JsonValue>(&source) {
            let line = source
                .lines()
                .nth(error.line().saturating_sub(1))
                .unwrap_or("");
            let mut start = error.column().saturating_sub(81).min(line.len());
            while !line.is_char_boundary(start) {
                start += 1;
            }
            let excerpt = line[start..].chars().take(240).collect::<String>();
            validation["error"] = serde_json::json!({
                "kind": "invalid_json", "code": "invalid_json",
                "message": error.to_string(), "line": error.line(), "column": error.column(),
                "excerpt": excerpt, "excerpt_start_column": start + 1,
            });
        }
        lua.to_value(&validation)
    })?;
    typed_json.set("validate", validate)?;
    typed_json.set(
        "schema",
        lua.create_function(|lua, schema: Value| {
            let encoded: JsonValue = lua.from_value(schema)?;
            let schema: mag::schema::TypeSchema =
                serde_json::from_value(encoded).map_err(|error| {
                    mlua::Error::runtime(format!("invalid MAG type schema: {error}"))
                })?;
            lua.to_value(&schema.to_json_schema())
        })?,
    )?;
    nefor_tbl.set("typed_json", typed_json)?;
    Ok(())
}

/// `nefor.json.{encode, decode}` over serde_json (mlua serialize bridge).
/// Mirrors the engine's `nefor::lua::bindings::install_json`.
fn install_json(lua: &Lua, nefor_tbl: &Table) -> Result<(), MagError> {
    let json = lua.create_table()?;

    let encode = lua.create_function(|lua, value: Value| {
        let v: JsonValue = lua.from_value(value)?;
        serde_json::to_string(&v)
            .map_err(|e| mlua::Error::runtime(format!("nefor.json.encode: {e}")))
    })?;
    json.set("encode", encode)?;

    let decode = lua.create_function(|lua, s: String| {
        let v: JsonValue = serde_json::from_str(&s)
            .map_err(|e| mlua::Error::runtime(format!("nefor.json.decode: {e}")))?;
        lua.to_value(&v)
    })?;
    json.set("decode", decode)?;
    json.set(
        "parse",
        lua.create_function(|lua, source: String| {
            match serde_json::from_str::<JsonValue>(&source) {
                Ok(value) => lua.to_value(&serde_json::json!({"ok": true, "value": value})),
                Err(error) => lua.to_value(&serde_json::json!({"ok": false, "error": {
                    "code": "invalid_json", "message": error.to_string(),
                    "line": error.line(), "column": error.column(),
                }})),
            }
        })?,
    )?;

    // serde_json null and arrays cross into Lua with mlua-owned identities:
    // null is a dedicated userdata sentinel and arrays carry a private
    // metatable (including empty arrays). Expose exact predicates so preview
    // validation can admit JSON-native values without admitting arbitrary
    // userdata or metatable-bearing tables.
    let is_null = lua.create_function(|_, value: Value| Ok(value.is_null()))?;
    json.set("is_null", is_null)?;
    let array_metatable = lua.array_metatable();
    let is_array = lua.create_function(move |_, value: Value| {
        Ok(matches!(value, Value::Table(ref table)
            if table.metatable().is_some_and(|mt| mt.to_pointer() == array_metatable.to_pointer())))
    })?;
    json.set("is_array", is_array)?;
    let array_metatable = lua.array_metatable();
    let mark_array = lua.create_function(move |_, table: Table| {
        table.set_metatable(Some(array_metatable.clone()));
        Ok(table)
    })?;
    json.set("mark_array", mark_array)?;

    nefor_tbl.set("json", json)?;
    Ok(())
}

/// `nefor.fs.*` — the subset the shared `output-persistence` lib needs:
/// `data_root`, `sessions_root`, `mkdir_p`, `read`, `write_file`, `write_file_new`, `exists`.
/// Matches the engine filesystem conventions: reads return bytes or nil and an
/// error string; mutations return status tables (`{ ok, error }`).
fn install_fs(
    lua: &Lua,
    nefor_tbl: &Table,
    data_root: String,
    sessions_root: Option<String>,
) -> Result<(), MagError> {
    let fs_tbl = lua.create_table()?;

    fs_tbl.set(
        "data_root",
        lua.create_function(move |_, _: ()| Ok(data_root.clone()))?,
    )?;
    fs_tbl.set(
        "sessions_root",
        lua.create_function(move |_, _: ()| Ok(sessions_root.clone()))?,
    )?;
    fs_tbl.set(
        "mkdir_p",
        lua.create_function(|lua, path: String| ok_or_err(lua, std::fs::create_dir_all(&path)))?,
    )?;
    fs_tbl.set(
        "exists",
        lua.create_function(|_, path: String| Ok(Path::new(&path).exists()))?,
    )?;
    fs_tbl.set(
        "write_file",
        lua.create_function(|lua, (path, content): (String, String)| {
            ok_or_err(lua, std::fs::write(&path, content))
        })?,
    )?;
    fs_tbl.set(
        "write_file_new",
        lua.create_function(|lua, (path, content): (String, mlua::String)| {
            use std::io::Write as _;
            let result = std::fs::File::create_new(path)
                .and_then(|mut file| file.write_all(&content.as_bytes()));
            ok_or_err(lua, result)
        })?,
    )?;
    fs_tbl.set(
        "write_arrival_file_new",
        lua.create_function(|lua, (path, content): (String, mlua::String)| {
            use std::io::Write as _;
            let result =
                publish_arrival_file(Path::new(&path), |file| file.write_all(&content.as_bytes()));
            let code = result.as_ref().err().map(|error| match error.kind() {
                std::io::ErrorKind::AlreadyExists => "already_exists",
                _ => "write_failed",
            });
            let result = ok_or_err(lua, result)?;
            result.set("code", code)?;
            Ok(result)
        })?,
    )?;
    fs_tbl.set(
        "write_file_atomic",
        lua.create_function(|lua, (path, content): (String, String)| {
            let destination = Path::new(&path);
            let temporary = destination.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            let result = std::fs::write(&temporary, content)
                .and_then(|()| std::fs::rename(&temporary, destination));
            if result.is_err() {
                let _ = std::fs::remove_file(&temporary);
            }
            ok_or_err(lua, result)
        })?,
    )?;
    fs_tbl.set(
        "read",
        lua.create_function(|lua, path: mlua::Value| {
            let mlua::Value::String(path) = path else {
                return Err(mlua::Error::RuntimeError(
                    "nefor.fs.read: expected a string path".into(),
                ));
            };
            match std::fs::read(&*path.to_str()?) {
                Ok(content) => Ok((Some(lua.create_string(content)?), None)),
                Err(error) => Ok((None, Some(error.to_string()))),
            }
        })?,
    )?;

    nefor_tbl.set("fs", fs_tbl)?;
    Ok(())
}

// A create-only link publishes the completed temporary file at the final
// path atomically. An error after a partial write never exposes that prefix
// at the final name, and a competing writer's final file stays untouched.
fn publish_arrival_file(
    destination: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let directory = destination.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "arrival path has no parent",
        )
    })?;
    let temporary = directory.join(format!(".mag-arrival-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::File::create_new(&temporary)?;
    let written = write(&mut file);
    drop(file);
    let result = written.and_then(|()| std::fs::hard_link(&temporary, destination));
    let _ = std::fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod arrival_file_tests {
    use super::*;
    use std::io::{Error, ErrorKind, Write};

    #[test]
    fn failed_write_never_publishes_partial_arrival_and_retry_is_create_only() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("@arrival-5.output");
        let err = publish_arrival_file(&destination, |file| {
            file.write_all(b"partial")?;
            Err(Error::other("injected failure"))
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Other);
        assert!(!destination.exists());
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
        let expected = b"complete\0\xffbytes";
        publish_arrival_file(&destination, |file| file.write_all(expected)).unwrap();
        let collision =
            publish_arrival_file(&destination, |file| file.write_all(b"replace")).unwrap_err();
        assert_eq!(collision.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(destination).unwrap(), expected);
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }
}

fn ok_or_err(lua: &Lua, result: std::io::Result<()>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match result {
        Ok(()) => t.set("ok", true)?,
        Err(e) => {
            t.set("ok", false)?;
            t.set("error", e.to_string())?;
        }
    }
    Ok(t)
}
