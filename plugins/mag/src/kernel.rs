// The embedded Lua VM and the types the graph runtime shares with its callers.
//
// `load_entry` creates a VM with the native surface MAG's Lua code needs
// (log, json, fs, a millisecond clock, opaque ids) and evaluates an entry
// file: the work host the graph runtime drives (`work-host.lua`, see
// `work_bridge.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::error::MagError;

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
/// inside `begin_run` and never passes through here.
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
/// (`mag.run_complete`). Carries the sink's final result INLINE: the terminal
/// reply is the one place the control plane consumes the result itself (the
/// lead relays it to the model).
#[derive(Debug, Clone)]
pub(crate) struct RunCompletion {
    pub result: Option<JsonValue>,
    pub image_references: Option<JsonValue>,
}

/// Creates a VM with the `nefor` surface, points `package.path` at the entry's
/// directory and `lua_trees`, and evaluates the entry file, which must return
/// a table.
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

/// Install the `nefor` global node code needs: `log`, `json`, `fs`, a
/// millisecond clock, and opaque ids.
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
    install_mag_validation(lua, &nefor)?;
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

    lua.globals().set("nefor", nefor)?;
    Ok(())
}

fn mag_schema(lua: &Lua, value: Value) -> mlua::Result<mag::schema::TypeSchema> {
    serde_json::from_value(lua.from_value(value)?)
        .map_err(|error| mlua::Error::runtime(format!("invalid MAG type schema: {error}")))
}

fn install_mag_validation(lua: &Lua, nefor: &Table) -> mlua::Result<()> {
    let semantic_type = lua.create_table()?;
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

    nefor.set("semantic_type", semantic_type)?;

    let typed_json = lua.create_table()?;
    typed_json.set(
        "schema",
        lua.create_function(|lua, schema: Value| {
            lua.to_value(&mag_schema(lua, schema)?.to_json_schema())
        })?,
    )?;
    let validate = lua.create_function(|lua, (schema, source): (Value, String)| {
        let schema = mag_schema(lua, schema)?;
        match serde_json::from_str::<JsonValue>(&source) {
            Ok(value) => lua.to_value(&schema.validate_value(value)),
            Err(error) => {
                let line = source
                    .lines()
                    .nth(error.line().saturating_sub(1))
                    .unwrap_or("");
                let mut start = error.column().saturating_sub(81).min(line.len());
                while !line.is_char_boundary(start) {
                    start += 1;
                }
                let excerpt = line[start..].chars().take(240).collect::<String>();
                lua.to_value(&serde_json::json!({"ok": false, "error": {
                    "kind": "invalid_json", "code": "invalid_json",
                    "message": error.to_string(), "line": error.line(), "column": error.column(),
                    "excerpt": excerpt, "excerpt_start_column": start + 1,
                }}))
            }
        }
    })?;
    typed_json.set("validate", validate)?;
    nefor.set("typed_json", typed_json)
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

/// `nefor.fs.*` — the subset the kernel's work needs: `data_root`,
/// `sessions_root`, `mkdir_p`, `read`, `write_file`, `write_file_new`,
/// `write_file_atomic`, `exists`.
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
