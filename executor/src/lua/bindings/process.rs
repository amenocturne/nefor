//! `nefor.process`: timers, and lines over a socket. Neither starts a program.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use mlua::{Function, IntoLuaMulti, Lua, RegistryKey, Table};
use tokio::sync::mpsc;

use super::super::callback_error::raised;

/// A Lua function that a task wants called. Tasks run on other threads, so the
/// owner of Lua calls it.
pub enum Callback {
    Timer {
        handler: RegistryKey,
        canceled: Arc<AtomicBool>,
    },
    Line {
        handler: Arc<RegistryKey>,
        line: String,
        /// What the handler is called in an error.
        name: &'static str,
    },
}

pub fn install_process(
    lua: &Lua,
    nefor: &Table,
    callbacks: mpsc::UnboundedSender<Callback>,
) -> mlua::Result<()> {
    let process = lua.create_table()?;
    super::unix_lines::install(lua, &process, callbacks.clone())?;
    process.set(
        "after",
        lua.create_function(move |lua, (delay_ms, handler): (u32, Function)| {
            let canceled = Arc::new(AtomicBool::new(false));
            let elapsed = Callback::Timer {
                handler: lua.create_registry_value(handler)?,
                canceled: Arc::clone(&canceled),
            };
            let callbacks = callbacks.clone();
            let at = tokio::time::Instant::now() + Duration::from_millis(delay_ms.into());
            let timer = tokio::spawn(async move {
                tokio::time::sleep_until(at).await;
                let _ = callbacks.send(elapsed);
            });
            lua.create_function(move |_, ()| {
                // Its callback may already be waiting for its turn.
                canceled.store(true, Ordering::Relaxed);
                timer.abort();
                Ok(())
            })
        })?,
    )?;
    nefor.set("process", process)
}

impl Callback {
    pub fn run(self, lua: &Lua) {
        match self {
            Self::Timer { canceled, .. } if canceled.load(Ordering::Relaxed) => {}
            Self::Timer { handler, .. } => call(lua, "timer", &handler, ()),
            Self::Line {
                handler,
                line,
                name,
            } => call(lua, name, &handler, line),
        }
    }
}

fn call(lua: &Lua, name: &str, handler: &RegistryKey, args: impl IntoLuaMulti) {
    let result = lua
        .registry_value::<Function>(handler)
        .and_then(|handler| handler.call::<()>(args));
    if let Err(error) = result {
        raised(lua, name, &error);
    }
}
