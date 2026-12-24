use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use mlua::{Lua, RegistryKey, Table, Value};
use nefor::bus::frame::{normalize_line, AdmissionError};

pub type CooperativeTasks = Arc<Mutex<VecDeque<RegistryKey>>>;
use crate::event_log::LogEntry;
use crate::newtypes::{PluginName, Timestamp};
use mlua::LuaSerdeExt;

/// Routing selected by Lua for an outbound publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTarget {
    /// Broadcast to all connected plugins.
    Broadcast,
    /// Deliver only to the named plugin.
    Targeted(PluginName),
}

pub(crate) fn admission_result<T>(
    lua: &Lua,
    result: Result<T, AdmissionError>,
) -> mlua::Result<(Option<T>, Option<Table>)> {
    match result {
        Ok(value) => Ok((Some(value), None)),
        Err(error) => {
            let value = lua.create_table()?;
            value.set("code", error.kind())?;
            value.set("message", error.to_string())?;
            Ok((None, Some(value)))
        }
    }
}

fn parse_send_args(
    binding: &str,
    args: mlua::Variadic<Value>,
) -> mlua::Result<(SendTarget, String)> {
    let payload = match args.first() {
        Some(Value::String(s)) => s.to_str()?.to_owned(),
        Some(other) => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: payload must be a string (got {})",
                other.type_name(),
            )));
        }
        None => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: payload required (first argument must be a string)",
            )));
        }
    };
    let target = match args.get(1) {
        None | Some(Value::Nil) => SendTarget::Broadcast,
        Some(Value::String(s)) => {
            let name = PluginName::new(s.to_str()?.to_owned())
                .map_err(|e| mlua::Error::runtime(format!("nefor.engine.{binding}: {e}")))?;
            SendTarget::Targeted(name)
        }
        Some(other) => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: target must be a string or nil (got {})",
                other.type_name(),
            )));
        }
    };
    Ok((target, payload))
}

pub(crate) fn install_local_engine(
    lua: &Lua,
    engine: &Table,
    engine_executable: impl Fn() -> std::io::Result<std::path::PathBuf> + Send + Sync + 'static,
) -> mlua::Result<()> {
    super::exec::install_exec(lua, engine)?;
    let version = lua.create_function(|_, _: ()| Ok(env!("NEFOR_FULL_VERSION")))?;
    engine.set("version", version)?;
    engine.set("release_version", env!("CARGO_PKG_VERSION"))?;
    engine.set(
        "executable",
        lua.create_function(move |_, _: ()| match engine_executable() {
            Ok(path) => Ok((path.into_os_string().into_string().ok(), None)),
            Err(err) => Ok((None, Some(err.to_string()))),
        })?,
    )?;
    // Return the local clock in the timestamp format used by wire envelopes.
    let now_fn = lua.create_function(|_, _: ()| Ok(Timestamp::now().to_iso8601()))?;
    engine.set("now", now_fn)?;

    engine.set(
        "cwd",
        lua.create_function(|_, _: ()| {
            Ok(std::env::current_dir()
                .ok()
                .map(|path| path.to_string_lossy().into_owned()))
        })?,
    )?;

    Ok(())
}

pub(crate) fn install_defer(
    lua: &Lua,
    engine: &Table,
    cooperative_tasks: CooperativeTasks,
) -> mlua::Result<()> {
    let task_lua = lua.clone();
    let defer_fn = lua.create_function(move |_, callback: Value| {
        let Value::Function(callback) = callback else {
            return Err(mlua::Error::runtime(
                "nefor.engine.defer: callback must be a function",
            ));
        };
        let key = task_lua.create_registry_value(callback)?;
        let mut tasks = cooperative_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.push_back(key);
        Ok(())
    })?;
    engine.set("defer", defer_fn)
}

pub(crate) fn install_send(
    lua: &Lua,
    engine: &Table,
    send: impl Fn(&Lua, SendTarget, String) -> mlua::Result<Result<usize, AdmissionError>>
        + Send
        + Sync
        + 'static,
) -> mlua::Result<()> {
    let send = Arc::new(send);
    let plain = Arc::clone(&send);
    engine.set(
        "send",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("send", args)?;
            plain(lua, target, payload)?.map_err(mlua::Error::external)?;
            Ok(())
        })?,
    )?;
    let boolean = Arc::clone(&send);
    engine.set(
        "try_send",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("try_send", args)?;
            admission_result(lua, boolean(lua, target, payload)?.map(|_| true))
        })?,
    )?;
    engine.set(
        "try_send_indexed",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("try_send_indexed", args)?;
            admission_result(lua, send(lua, target, payload)?)
        })?,
    )?;
    engine.set(
        "error_kind",
        lua.create_function(|_, value: Value| {
            fn classify(error: &mlua::Error) -> Option<&'static str> {
                match error {
                    mlua::Error::ExternalError(error) => error
                        .downcast_ref::<AdmissionError>()
                        .map(AdmissionError::kind),
                    mlua::Error::CallbackError { cause, .. } => classify(cause),
                    _ => None,
                }
            }
            Ok(match value {
                Value::Error(error) => classify(&error),
                _ => None,
            })
        })?,
    )
}

fn log_entry(lua: &Lua, row: Value) -> mlua::Result<Result<LogEntry, Table>> {
    match lua.from_value(row) {
        Ok(entry) => Ok(Ok(entry)),
        Err(mlua::Error::DeserializeError(message)) => {
            let error = lua.create_table()?;
            error.set("code", "invalid_log_entry")?;
            error.set("message", message)?;
            Ok(Err(error))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn install_publish(
    lua: &Lua,
    engine: &Table,
    publish: impl Fn(&Lua, Vec<LogEntry>) -> mlua::Result<usize> + Send + 'static,
) -> mlua::Result<()> {
    engine.set(
        "check_log_entry",
        lua.create_function(|lua, row: Value| Ok(log_entry(lua, row)?.map(|_| true)))?,
    )?;

    engine.set(
        "publish",
        lua.create_function(move |lua, rows: Table| {
            let mut entries = Vec::with_capacity(rows.raw_len());
            for row in rows.sequence_values::<Value>() {
                match log_entry(lua, row?)? {
                    Ok(entry) => entries.push(entry),
                    Err(error) => return Ok(Err(error)),
                }
            }
            // Sequence iteration stops at the first hole, even with later rows.
            if rows.pairs::<Value, Value>().count() != entries.len() {
                return Err(mlua::Error::runtime("publish expects a dense array"));
            }
            Ok(Ok(publish(lua, entries)?))
        })?,
    )
}

// A local framing check only: the broker still owns publication.
pub(crate) fn install_check_frame(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    engine.set(
        "check_frame",
        lua.create_function(|lua, args: mlua::Variadic<Value>| {
            let (_, payload) = parse_send_args("check_frame", args)?;
            admission_result(lua, normalize_line(payload).map(|_| true))
        })?,
    )
}

#[cfg(test)]
mod tests;
