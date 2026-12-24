//! `nefor.spawn`: programs that run beside the config, and what they do.

use std::path::Path;

use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value};
use nefor::protocol::{BusCommand, ProcessName, ProcessObservation};

use super::{
    super::{
        callback_error,
        host::{host, host_mut},
    },
    engine::{failure, Failure},
};

/// They live as long as the program, also when Lua drops its handle.
#[derive(Clone, Default)]
pub(crate) struct ProgramCallbacks {
    on_stdout: Option<Function>,
    on_stderr: Option<Function>,
    on_exit: Option<Function>,
}

pub(crate) fn install(lua: &Lua, nefor: &Table) -> mlua::Result<()> {
    nefor.set("spawn", lua.create_function(spawn)?)
}

fn spawn(lua: &Lua, options: Table) -> mlua::Result<(Option<Program>, Option<String>)> {
    let command = command_of(&options)?;
    let mut callbacks = ProgramCallbacks::default();
    for pair in options.pairs::<String, Value>() {
        let (option, value) = pair?;
        let callback = match option.as_str() {
            "command" => continue,
            "on_stdout" => &mut callbacks.on_stdout,
            "on_stderr" => &mut callbacks.on_stderr,
            "on_exit" => &mut callbacks.on_exit,
            _ => return Err(invalid(&option)),
        };
        let Value::Function(function) = value else {
            return Err(invalid(&option));
        };
        *callback = Some(function);
    }
    let mut host = host_mut(lua)?;
    host.programs_started += 1;
    let file = Path::new(&command[0])
        .file_name()
        .map_or_else(|| command[0].as_str().into(), |name| name.to_string_lossy());
    let name = ProcessName(format!("{file}-{}", host.programs_started));
    let started = host.engine.program(BusCommand::Spawn {
        peer: name.clone(),
        command,
    })?;
    if let Err(error) = started {
        return Ok((None, Some(error.to_string())));
    }
    host.programs.insert(name.clone(), callbacks);
    Ok((Some(Program(name)), None))
}

fn invalid(option: &str) -> mlua::Error {
    mlua::Error::runtime(format!("nefor.spawn: invalid option '{option}'"))
}

fn command_of(options: &Table) -> mlua::Result<Vec<String>> {
    let args = options.raw_get::<Table>("command")?;
    let invalid = || {
        mlua::Error::runtime(
            "nefor.spawn: command must be an array of strings starting with a program",
        )
    };
    let mut command = Vec::new();
    for arg in args.sequence_values::<Value>() {
        let Value::String(arg) = arg? else {
            return Err(invalid());
        };
        command.push(arg.to_str()?.to_owned());
    }
    let dense = args.pairs::<Value, Value>().count() == command.len();
    if !dense || command.first().is_none_or(String::is_empty) {
        return Err(invalid());
    }
    Ok(command)
}

/// The handle Lua has.
struct Program(ProcessName);

type Outcome = mlua::Result<(Option<bool>, Option<Failure>)>;

impl UserData for Program {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |lua, Self(peer), line: String| {
            let peer = peer.clone();
            command(lua, BusCommand::Deliver { peer, line })
        });
        methods.add_method("close", |lua, Self(peer), ()| {
            let peer = peer.clone();
            command(lua, BusCommand::CloseInput { peer })
        });
        methods.add_method("kill", |lua, Self(peer), ()| {
            let peer = peer.clone();
            command(lua, BusCommand::Kill { peer })
        });
    }
}

fn command(lua: &Lua, command: BusCommand) -> Outcome {
    let result = host(lua)?.engine.program(command)?;
    Ok(match result {
        Ok(()) => (Some(true), None),
        Err(error) => (None, Some(failure(lua, error.code(), &error)?)),
    })
}

/// Tell the config what a program did.
pub(crate) fn observed(lua: &Lua, observation: ProcessObservation) -> mlua::Result<()> {
    let call = |callback: Option<Function>, name: &str, value: Value| {
        let result = callback.map_or(Ok(()), |callback| callback.call::<()>(value));
        if let Err(error) = result {
            callback_error::raised(lua, name, &error);
        }
    };
    let callbacks_of = |peer| Ok::<_, mlua::Error>(host(lua)?.programs.get(peer).cloned());
    match observation {
        ProcessObservation::Stdout { peer, lines } => {
            let callback = callbacks_of(&peer)?.and_then(|callbacks| callbacks.on_stdout);
            for line in lines {
                let line = lua.create_string(line)?;
                call(callback.clone(), "on_stdout", Value::String(line));
            }
        }
        ProcessObservation::Stderr { peer, line } => {
            let callback = callbacks_of(&peer)?.and_then(|callbacks| callbacks.on_stderr);
            let line = lua.create_string(line)?;
            call(callback, "on_stderr", Value::String(line));
        }
        ProcessObservation::Exit { peer, code } => {
            let callbacks = host_mut(lua)?.programs.remove(&peer);
            let callback = callbacks.and_then(|callbacks| callbacks.on_exit);
            call(callback, "on_exit", Value::Integer(code.into()));
        }
    }
    Ok(())
}
