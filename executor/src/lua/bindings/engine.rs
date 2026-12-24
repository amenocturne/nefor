//! `nefor.engine`: send messages, defer work, run a program and wait for it,
//! exit, and what the engine is.

use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value, Variadic};
use nefor::protocol::{one_line, NotOneLine};

use super::{super::host::publish, exec::install_exec};
use crate::{
    log_entry::{now, LogEntry, Name},
    lua::host::{host, host_mut, Phase, SyncProcesses, Task},
};

pub(crate) fn install(lua: &Lua, nefor: &Table) -> mlua::Result<()> {
    let engine = lua.create_table()?;
    install_exec(lua, &engine)?;
    engine.set(
        "version",
        lua.create_function(|_, ()| Ok(env!("NEFOR_FULL_VERSION")))?,
    )?;
    engine.set("release_version", env!("CARGO_PKG_VERSION"))?;
    engine.set("executable", lua.create_function(executable)?)?;
    engine.set("now", lua.create_function(|_, ()| Ok(now()))?)?;
    engine.set("cwd", lua.create_function(cwd)?)?;
    engine.set("defer", lua.create_function(defer)?)?;
    engine.set("send", lua.create_function(send)?)?;
    engine.set("try_send", lua.create_function(try_send)?)?;
    engine.set("try_send_indexed", lua.create_function(try_send_indexed)?)?;
    engine.set("check_frame", lua.create_function(check_frame)?)?;
    engine.set("check_log_entry", lua.create_function(check_log_entry)?)?;
    engine.set("publish", lua.create_function(publish_batch)?)?;
    engine.set("exit", lua.create_function(exit)?)?;
    install_sync_process_refusal(lua, &engine)?;
    nefor.set("engine", engine)
}

fn executable(_: &Lua, (): ()) -> mlua::Result<(Option<String>, Option<String>)> {
    let path = std::env::current_exe()
        .and_then(|executor| executor.with_file_name("nefor-engine").canonicalize());
    Ok(match path {
        Ok(path) => (path.into_os_string().into_string().ok(), None),
        Err(error) => (None, Some(error.to_string())),
    })
}

fn cwd(_: &Lua, (): ()) -> mlua::Result<Option<String>> {
    let folder = std::env::current_dir().ok();
    Ok(folder.map(|folder| folder.to_string_lossy().into_owned()))
}

fn defer(lua: &Lua, callback: Value) -> mlua::Result<()> {
    let Value::Function(callback) = callback else {
        return Err(mlua::Error::runtime(
            "nefor.engine.defer: callback must be a function",
        ));
    };
    host_mut(lua)?.tasks.push_back(Task::Deferred(callback));
    Ok(())
}

/// What a function returns for a failure to check: nothing, and `code` and
/// `message` beside it.
pub(super) type Failure = Table;

pub(super) fn failure(lua: &Lua, code: &str, message: impl ToString) -> mlua::Result<Failure> {
    let failure = lua.create_table()?;
    failure.set("code", code)?;
    failure.set("message", message.to_string())?;
    Ok(failure)
}

/// The line a send function was called with, and whom it is for.
fn message(
    function: &str,
    args: &[Value],
) -> mlua::Result<Result<(Option<Name>, String), NotOneLine>> {
    let wrong = |what: &str| mlua::Error::runtime(format!("nefor.engine.{function}: {what}"));
    let payload = match args.first() {
        Some(Value::String(payload)) => payload.to_str()?.to_owned(),
        Some(other) => {
            let got = other.type_name();
            return Err(wrong(&format!("payload must be a string (got {got})")));
        }
        None => return Err(wrong("payload required (first argument must be a string)")),
    };
    let target = match args.get(1) {
        None | Some(Value::Nil) => None,
        Some(Value::String(name)) => Some(
            Name::try_from(name.to_str()?.to_owned()).map_err(|error| wrong(&error.to_string()))?,
        ),
        Some(other) => {
            let got = other.type_name();
            return Err(wrong(&format!(
                "target must be a string or nil (got {got})"
            )));
        }
    };
    Ok(one_line(payload).map(|payload| (target, payload)))
}

/// Send the message; returns its position in the log.
fn send_message(
    lua: &Lua,
    function: &str,
    args: &[Value],
) -> mlua::Result<Result<usize, NotOneLine>> {
    match message(function, args)? {
        Ok((target, payload)) => publish(lua, &[LogEntry::now(target, payload)]).map(Ok),
        Err(error) => Ok(Err(error)),
    }
}

fn checked<T>(
    lua: &Lua,
    result: Result<T, NotOneLine>,
) -> mlua::Result<(Option<T>, Option<Failure>)> {
    Ok(match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(failure(lua, NotOneLine::CODE, error)?)),
    })
}

fn send(lua: &Lua, args: Variadic<Value>) -> mlua::Result<()> {
    send_message(lua, "send", &args)?.map_err(mlua::Error::external)?;
    Ok(())
}

fn try_send(lua: &Lua, args: Variadic<Value>) -> mlua::Result<(Option<bool>, Option<Failure>)> {
    checked(lua, send_message(lua, "try_send", &args)?.map(|_| true))
}

fn try_send_indexed(
    lua: &Lua,
    args: Variadic<Value>,
) -> mlua::Result<(Option<usize>, Option<Failure>)> {
    checked(lua, send_message(lua, "try_send_indexed", &args)?)
}

fn check_frame(lua: &Lua, args: Variadic<Value>) -> mlua::Result<(Option<bool>, Option<Failure>)> {
    checked(lua, message("check_frame", &args)?.map(|_| true))
}

fn log_entry(lua: &Lua, row: Value) -> mlua::Result<Result<LogEntry, Failure>> {
    Ok(match lua.from_value(row) {
        Ok(entry) => Ok(entry),
        Err(mlua::Error::DeserializeError(message)) => {
            Err(failure(lua, "invalid_log_entry", message)?)
        }
        Err(error) => return Err(error),
    })
}

fn check_log_entry(lua: &Lua, row: Value) -> mlua::Result<Result<bool, Failure>> {
    Ok(log_entry(lua, row)?.map(|_| true))
}

fn publish_batch(lua: &Lua, rows: Table) -> mlua::Result<Result<usize, Failure>> {
    let mut entries = Vec::with_capacity(rows.raw_len());
    for row in rows.sequence_values::<Value>() {
        match log_entry(lua, row?)? {
            Ok(entry) => entries.push(entry),
            Err(failure) => return Ok(Err(failure)),
        }
    }
    // The loop stops at the first hole, even with rows behind it.
    if rows.pairs::<Value, Value>().count() != entries.len() {
        return Err(mlua::Error::runtime("publish expects a dense array"));
    }
    publish(lua, &entries).map(Ok)
}

fn exit(lua: &Lua, code: i32) -> mlua::Result<()> {
    host_mut(lua)?.phase = Phase::Exiting;
    host(lua)?.engine.exit(code)
}

/// `refuse_sync_processes`, and the three functions it switches off.
fn install_sync_process_refusal(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    let globals = lua.globals();
    // They are replaced before init.lua runs, so a copy a config or library
    // keeps of one is switched off too.
    for (table, key, name) in [
        (engine, "exec", "nefor.engine.exec"),
        (&globals.get("os")?, "execute", "os.execute"),
        (&globals.get("io")?, "popen", "io.popen"),
    ] {
        let original = table.raw_get::<Function>(key)?;
        let guarded = lua.create_function(move |lua, args: MultiValue| {
            if host(lua)?.sync_processes == SyncProcesses::Refused {
                return Err(mlua::Error::runtime(format!(
                    "{name}: synchronous subprocess calls are disabled by this standalone composition"
                )));
            }
            original.call::<MultiValue>(args)
        })?;
        table.raw_set(key, guarded)?;
    }
    let refuse = lua.create_function(|lua, ()| {
        let mut host = host_mut(lua)?;
        if host.phase != Phase::Init {
            return Err(mlua::Error::runtime(
                "nefor.engine.refuse_sync_processes: must opt in during config boot",
            ));
        }
        host.sync_processes = SyncProcesses::Refused;
        Ok(())
    })?;
    engine.raw_set("refuse_sync_processes", refuse)
}
