//! Per-child callbacks live until exit, even if Lua drops the handle.
use std::{io::Write, num::NonZeroU64, path::Path};

use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value};
use nefor::bus::control::{BusCommand, BusFrame, ProcessName, ProcessObservation};

use super::{
    admission_result, callback_error, normalize_line, process_admission, process_result, Client,
};

struct Child {
    client: Client,
    peer: ProcessName,
}

impl Child {
    fn request(
        &self,
        lua: &Lua,
        command: impl FnOnce(NonZeroU64, ProcessName) -> BusCommand,
    ) -> mlua::Result<(Option<bool>, Option<Table>)> {
        let reply = self.client.request(|id| command(id, self.peer.clone()))?;
        if let BusFrame::ProcessResult {
            error: Some(nefor::bus::control::ProcessError::Failed { message }),
            ..
        } = reply
        {
            let error = lua.create_table()?;
            error.set("code", "failed")?;
            error.set("message", message)?;
            return Ok((None, Some(error)));
        }
        admission_result(lua, process_admission(reply)?.map(|()| true))
    }
}

impl UserData for Child {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |lua, child, line: String| {
            let line = match normalize_line(line) {
                Ok(line) => line,
                Err(error) => return admission_result(lua, Err(error)),
            };
            child.request(lua, |request_id, peer| BusCommand::Deliver {
                request_id,
                peer,
                lines: vec![line],
            })
        });
        methods.add_method("close", |lua, child, ()| {
            child.request(lua, |request_id, peer| BusCommand::CloseInput {
                request_id,
                peer,
            })
        });
        methods.add_method("kill", |lua, child, ()| {
            child.request(lua, |request_id, peer| BusCommand::Kill {
                request_id,
                peer,
            })
        });
    }
}

fn command(options: &Table) -> mlua::Result<Vec<String>> {
    let args = options.raw_get::<Table>("command")?;
    let invalid = || {
        mlua::Error::runtime(
            "nefor.spawn: command must be an array of strings starting with a program",
        )
    };
    let mut command = Vec::new();
    for i in 1..=args.raw_len() {
        let Value::String(arg) = args.raw_get(i)? else {
            return Err(invalid());
        };
        command.push(arg.to_str()?.to_owned());
    }
    if command.first().is_none_or(String::is_empty)
        || args.pairs::<Value, Value>().count() != command.len()
    {
        return Err(invalid());
    }
    Ok(command)
}

pub(super) fn install(lua: &Lua, nefor: &Table, client: Client) -> mlua::Result<Table> {
    let children = lua.create_table()?;
    let active = children.clone();
    let mut serial = 0u64;
    let spawn = lua.create_function_mut(move |lua, options: Table| {
        let command = command(&options)?;
        let callbacks = lua.create_table()?;
        for pair in options.pairs::<String, Value>() {
            let (key, value) = pair?;
            match key.as_str() {
                "command" => continue,
                "on_stdout" | "on_stderr" | "on_exit" if value.is_function() => {
                    callbacks.set(key, value)?
                }
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "nefor.spawn: invalid option '{key}'"
                    )))
                }
            }
        }
        serial += 1;
        let binary = Path::new(&command[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&command[0]);
        let peer = ProcessName::new(format!("{binary}-{serial}")).map_err(mlua::Error::external)?;
        let reply = client.request(|request_id| BusCommand::Spawn {
            request_id,
            peer: peer.clone(),
            command,
            foreground: false,
        })?;
        if let Err(error) = process_result(reply) {
            return Ok((None, Some(error.to_string())));
        }
        active.set(peer.as_str(), callbacks)?;
        Ok((
            Some(Child {
                client: client.clone(),
                peer,
            }),
            None,
        ))
    })?;
    nefor.set("spawn", spawn)?;
    Ok(children)
}

fn exit_code(outcome: &serde_json::Value) -> i64 {
    match outcome["kind"].as_str() {
        Some("clean_exit") => 0,
        Some("exit_code") => outcome["code"].as_i64().unwrap_or(1),
        Some("signal") => outcome["signal"].as_i64().map_or(1, |signal| 128 + signal),
        _ => 1,
    }
}

pub(super) fn dispatch(
    lua: &Lua,
    children: &Table,
    observation: &ProcessObservation,
) -> mlua::Result<bool> {
    use ProcessObservation::*;
    let peer = match observation {
        Stdout { peer, .. }
        | Stderr { peer, .. }
        | Exit { peer, .. }
        | TransportError { peer, .. } => peer.as_str(),
    };
    let Some(callbacks) = children.get::<Option<Table>>(peer)? else {
        return Ok(false);
    };
    match observation {
        Stdout { lines, .. } => {
            if let Some(callback) = callbacks.get::<Option<Function>>("on_stdout")? {
                for line in lines {
                    if let Err(error) = callback.call::<()>(line.as_str()) {
                        callback_error::raised(lua, "on_stdout", &error);
                    }
                }
            }
        }
        Stderr { line, .. } => {
            if let Some(callback) = callbacks.get::<Option<Function>>("on_stderr")? {
                let line = line.strip_suffix('\n').unwrap_or(line);
                if let Err(error) = callback.call::<()>(line) {
                    callback_error::raised(lua, "on_stderr", &error);
                }
            } else {
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
        }
        Exit { outcome, .. } => {
            children.raw_remove(peer)?;
            if let Some(callback) = callbacks.get::<Option<Function>>("on_exit")? {
                if let Err(error) = callback.call::<()>(exit_code(outcome)) {
                    callback_error::raised(lua, "on_exit", &error);
                }
            }
        }
        TransportError { .. } => {}
    }
    Ok(true)
}
