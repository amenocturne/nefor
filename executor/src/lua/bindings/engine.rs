//! `send` publishes one log entry. Its optional target is routing information
//! for Lua. `deliver` and `deliver_batch` queue lines for a peer without
//! publishing, so fan-out does not duplicate the original entry on replay.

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

fn admission_result<T>(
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

pub(crate) fn install_plugin_list(
    lua: &Lua,
    engine: &Table,
    names: impl Fn(&Lua) -> mlua::Result<Vec<PluginName>> + Send + 'static,
) -> mlua::Result<()> {
    let plugins_fn = lua.create_function(move |lua, _: ()| {
        let names = names(lua)?;
        let arr = lua.create_table()?;
        for (i, name) in names.into_iter().enumerate() {
            // Lua arrays are 1-indexed; the Lua caller iterates with ipairs.
            arr.set(i + 1, lua.create_string(name.as_str())?)?;
        }
        Ok(arr)
    })?;
    engine.set("plugins", plugins_fn)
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

pub(crate) fn install_delivery(
    lua: &Lua,
    engine: &Table,
    enqueue: impl Fn(PluginName, Vec<String>) -> mlua::Result<Result<(), AdmissionError>>
        + Clone
        + mlua::MaybeSend
        + 'static,
) -> mlua::Result<()> {
    let batch = move |lua: &Lua, peer: PluginName, payloads: Vec<String>| {
        let lines = payloads
            .into_iter()
            .map(normalize_line)
            .collect::<Result<_, _>>();
        let result = match lines {
            Ok(lines) => enqueue(peer, lines)?,
            Err(error) => Err(error),
        };
        admission_result(lua, result.map(|_| true))
    };
    let single = batch.clone();
    let deliver_fn = lua.create_function(move |lua, args: mlua::Variadic<Value>| {
        let peer = match args.first() {
            Some(Value::String(s)) => {
                let raw = s.to_str()?.to_owned();
                PluginName::new(raw)
                    .map_err(|e| mlua::Error::runtime(format!("nefor.engine.deliver: {e}")))?
            }
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver: peer must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver: peer required (first argument must be a string)",
                ));
            }
        };
        let payload = match args.get(1) {
            Some(Value::String(s)) => s.to_str()?.to_owned(),
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver: payload must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver: payload required (second argument must be a string)",
                ));
            }
        };
        single(lua, peer, vec![payload])
    })?;
    engine.set("deliver", deliver_fn)?;

    // nefor.engine.deliver_batch(peer, payloads) — ordered delivery of a
    // whole batch, with no other delivery interleaved.
    let deliver_batch_fn = lua.create_function(move |lua, args: mlua::Variadic<Value>| {
        let peer = match args.first() {
            Some(Value::String(s)) => {
                let raw = s.to_str()?.to_owned();
                PluginName::new(raw)
                    .map_err(|e| mlua::Error::runtime(format!("nefor.engine.deliver_batch: {e}")))?
            }
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver_batch: peer must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver_batch: peer required (first argument must be a string)",
                ));
            }
        };
        let payload_table = match args.get(1) {
            Some(Value::Table(table)) => table,
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver_batch: payloads must be a table (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver_batch: payloads required (second argument must be a table)",
                ));
            }
        };
        let mut payloads = Vec::with_capacity(payload_table.raw_len());
        for index in 1..=payload_table.raw_len() {
            match payload_table.raw_get::<Value>(index)? {
                Value::String(s) => payloads.push(s.to_str()?.to_owned()),
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "nefor.engine.deliver_batch: payload at index {index} must be a string (got {})",
                        other.type_name(),
                    )));
                }
            }
        }
        batch(lua, peer, payloads)
    })?;
    engine.set("deliver_batch", deliver_batch_fn)?;

    Ok(())
}

// Keep delivery errors distinct from native admission: a missing receipt does
// not prove that native admission rejected the send.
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

pub(crate) fn install_publish(
    lua: &Lua,
    engine: &Table,
    publish: impl Fn(&Lua, Vec<LogEntry>) -> mlua::Result<usize> + Send + 'static,
) -> mlua::Result<()> {
    engine.set(
        "check_log_entry",
        lua.create_function(|lua, row: Value| {
            let _: LogEntry = lua.from_value(row)?;
            Ok(())
        })?,
    )?;

    engine.set(
        "publish",
        lua.create_function(move |lua, rows: Table| {
            let mut entries = Vec::new();
            for row in rows.sequence_values::<Value>() {
                let entry: LogEntry = lua.from_value(row?)?;
                entries.push(entry);
            }
            publish(lua, entries)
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
mod tests {
    use super::*;

    #[test]
    fn cwd_is_the_process_working_directory() {
        let lua = Lua::new();
        let engine = lua.create_table().unwrap();
        install_local_engine(&lua, &engine, std::env::current_exe).unwrap();
        let cwd: mlua::Function = engine.get("cwd").unwrap();
        assert_eq!(
            cwd.call::<String>(()).unwrap(),
            std::env::current_dir().unwrap().to_string_lossy()
        );
    }

    #[test]
    fn delivery_reports_a_closed_writer() {
        let lua = Lua::new();
        let engine = lua.create_table().unwrap();
        install_delivery(&lua, &engine, |peer, _| {
            Ok(Err(AdmissionError::WriterClosed(peer.as_str().to_owned())))
        })
        .unwrap();
        lua.globals().set("engine", engine).unwrap();
        lua.load(
            r#"
            local ok, err = engine.deliver_batch("peer", {"first", "second"})
            assert(ok == nil and err.code == "writer_closed" and err.message:find("peer"))
        "#,
        )
        .exec()
        .unwrap();
    }
}
