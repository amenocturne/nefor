//! What the bindings and the owner loop share: the engine, and what the config
//! has asked for.

use std::collections::{HashMap, VecDeque};

use mlua::{AppDataRef, AppDataRefMut, Function, Lua};
use nefor::protocol::{ProcessName, ProcessObservation};

use super::bindings::{bus::Reader, spawn::ProgramCallbacks};
use crate::{engine_client::EngineClient, log_entry::LogEntry};

/// Kept in the Lua state. Never hold it while calling Lua: what is called may
/// need it too.
pub(crate) struct Host {
    pub(crate) engine: EngineClient,
    /// The length of the log after our last append. Nobody else appends.
    pub(crate) log_end: usize,
    pub(crate) readers: Vec<Reader>,
    pub(crate) tasks: VecDeque<Task>,
    pub(crate) programs: HashMap<ProcessName, ProgramCallbacks>,
    pub(crate) programs_started: u64,
    pub(crate) phase: Phase,
    pub(crate) sync_processes: SyncProcesses,
}

/// Work that waits until all we appended was read back.
pub(crate) enum Task {
    Deferred(Function),
    Observed(ProcessObservation),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// `init.lua` runs.
    Init,
    Running,
    /// The config has asked the engine to exit.
    Exiting,
}

/// Whether the config lets itself wait for a program.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncProcesses {
    Allowed,
    Refused,
}

impl Host {
    pub(crate) fn install(lua: &Lua, engine: EngineClient) {
        lua.set_app_data(Self {
            engine,
            log_end: 0,
            readers: Vec::new(),
            tasks: VecDeque::new(),
            programs: HashMap::new(),
            programs_started: 0,
            phase: Phase::Init,
            sync_processes: SyncProcesses::Allowed,
        });
    }
}

pub(crate) fn host(lua: &Lua) -> mlua::Result<AppDataRef<'_, Host>> {
    lua.app_data_ref().ok_or_else(no_engine)
}

pub(crate) fn host_mut(lua: &Lua) -> mlua::Result<AppDataRefMut<'_, Host>> {
    lua.app_data_mut().ok_or_else(no_engine)
}

fn no_engine() -> mlua::Error {
    mlua::Error::runtime("this Lua state has no engine")
}

/// Append rows. Returns the position of the last one, which readers get later.
pub(crate) fn publish(lua: &Lua, rows: &[LogEntry]) -> mlua::Result<usize> {
    let rows = rows
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(mlua::Error::external)?;
    let mut host = host_mut(lua)?;
    host.log_end = host.engine.publish(rows)?;
    Ok(host.log_end)
}
