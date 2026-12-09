// The embedded Lua VM and the types the graph runtimes share.
//
// `load_entry` creates a VM with the native surface MAG's Lua code needs
// (log, json, fs, a millisecond clock, and a bus-emit queue) and evaluates an
// entry file: the Lua kernel (`init.lua`, see `lua_kernel.rs`) or the work
// host the Rust runtime drives (`work-host.lua`, see `work_bridge.rs`).
//
// The bus seam is a queue, not an async callback: Lua code calls
// `nefor.emit` synchronously, so emitted bodies land on an in-VM array that
// the host drains after each call.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::error::MagError;

/// Global Lua array `nefor.emit` appends to; the Lua kernel host drains it.
pub(crate) const EMIT_QUEUE: &str = "__mag_emit_queue";

/// The fold's verdict on one applied modification (`{ ok, error }` from the
/// kernel's `start` / `apply` seams).
#[derive(Debug, Clone)]
pub(crate) struct ApplyOutcome {
    pub ok: bool,
    pub error: Option<String>,
}

/// `begin_run`'s verdict: whether the run context was created, plus the ids
/// of stale runs the kernel reaped at the session boundary (contexts left by
/// a previous session's never-terminated runs) — the host fails their
/// still-pending execute replies.
#[derive(Debug, Clone)]
pub(crate) struct BeginRunOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub reaped: Vec<String>,
}

pub(crate) struct RunMetadata<'a> {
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
pub(crate) struct ExecutionResolvedModel {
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
pub(crate) struct ExecutionModelSnapshot {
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
    pub(crate) fn validate(self) -> Result<Self, String> {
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
pub(crate) enum TeardownReason {
    RunComplete,
    RunFailed,
    Killed,
}

impl TeardownReason {
    pub(crate) fn as_str(self) -> &'static str {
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
pub(crate) struct RunCompletion {
    pub output_path: Option<String>,
    pub persisted: bool,
    pub result: Option<JsonValue>,
    pub image_references: Option<JsonValue>,
}

/// Creates a VM with the `nefor` surface, points `package.path` at the entry's
/// directory and `lua_trees`, and evaluates the entry file, which must return
/// a table. Shared by the kernel (init.lua) and the work host (work-host.lua).
pub(crate) fn load_entry(
    path: &Path,
    lua_trees: &[PathBuf],
    data_root: String,
    sessions_root: Option<String>,
) -> Result<(Lua, Table), MagError> {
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
    match value {
        Value::Table(entry) => Ok((lua, entry)),
        other => Err(MagError::KernelNotTable {
            path: path.display().to_string(),
            got: other.type_name().to_string(),
        }),
    }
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
    nefor_mag_lua::install_typed_json(lua, &nefor)?;
    nefor_mag_lua::install_semantic_type(lua, &nefor)?;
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
pub(crate) fn publish_arrival_file(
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
