//! The one thread that calls Lua. Tasks on other threads carry messages, so
//! they go on while Lua works or waits.

use std::path::Path;

use mlua::Lua;
use nefor::protocol::BusFrame;
use tokio::sync::mpsc::{self, error::TryRecvError};

use super::{
    bindings::{bus, spawn, Callback},
    callback_error,
    config::{load_init, new_lua, ConfigError},
    host::{host, host_mut, Phase, Task},
};
use crate::{
    engine_client::{EngineClient, Told},
    log_entry::LogEntry,
    paths::DataDir,
};

/// Run the config until it exits or the engine is gone.
pub(crate) fn run(
    init: &Path,
    argv: &[String],
    data_dir: DataDir,
    engine: EngineClient,
    told: Told,
) -> Result<(), ConfigError> {
    let (callbacks, called) = mpsc::unbounded_channel();
    let lua = new_lua(engine, data_dir, argv, callbacks)?;
    load_init(&lua, init)?;
    let sent_by_init = {
        let mut host = host_mut(&lua)?;
        // A config that only printed help or found a mistake is done.
        if host.phase == Phase::Exiting {
            return Ok(());
        }
        host.engine.read_log()?;
        host.phase = Phase::Running;
        host.log_end
    };
    let mut owner = Owner {
        lua,
        told,
        called,
        rows: Vec::new(),
        waiting: None,
        turn: Turn::Callback,
    };
    // What init.lua sent is read as a whole before anything else happens.
    while owner.rows.len() < sent_by_init {
        let Some(frame) = owner.told.blocking_recv() else {
            return Ok(());
        };
        owner.take(frame)?;
    }
    owner.run()?;
    Ok(())
}

struct Owner {
    lua: Lua,
    told: Told,
    called: mpsc::UnboundedReceiver<Callback>,
    /// Every row of the log so far. A reader may ask for old ones.
    rows: Vec<LogEntry>,
    /// A callback, and the length of the log it waits for: the rows we had
    /// appended when it came are read first. Waiting for all we append would
    /// keep it waiting while handlers go on sending.
    waiting: Option<(Callback, usize)>,
    turn: Turn,
}

/// What may run next.
enum Turn {
    Callback,
    Task,
}

impl Owner {
    fn run(&mut self) -> mlua::Result<()> {
        loop {
            // Readers come first, also the ones that a reader has just added.
            let busy = if bus::has_unread(&self.lua, &self.rows)? {
                bus::read_rows(&self.lua, &self.rows)?;
                true
            } else {
                self.run_one()?
            };
            let frame = match self.told.try_recv() {
                Ok(frame) => Some(frame),
                Err(TryRecvError::Empty) if busy && self.has_all_rows()? => None,
                Err(TryRecvError::Empty) => match self.sleep() {
                    Woken::Told(frame) => Some(frame),
                    Woken::Called(callback) => {
                        self.keep_waiting(callback)?;
                        None
                    }
                    Woken::EngineGone => return Ok(()),
                },
                Err(TryRecvError::Disconnected) => return Ok(()),
            };
            if let Some(frame) = frame {
                let is_row = matches!(frame, BusFrame::Entry { .. });
                self.take(frame)?;
                if is_row {
                    bus::read_rows(&self.lua, &self.rows)?;
                }
            }
        }
    }

    /// Run one callback or one task. They take turns, so none waits for the end
    /// of a flood of the other.
    fn run_one(&mut self) -> mlua::Result<bool> {
        match self.turn {
            Turn::Callback => {
                self.turn = Turn::Task;
                Ok(self.run_callback()? || self.run_task()?)
            }
            Turn::Task => {
                self.turn = Turn::Callback;
                Ok(self.run_task()? || self.run_callback()?)
            }
        }
    }

    fn run_callback(&mut self) -> mlua::Result<bool> {
        if self.waiting.is_none() {
            if let Ok(callback) = self.called.try_recv() {
                self.keep_waiting(callback)?;
            }
        }
        let read = self.rows.len();
        let Some((callback, _)) = self.waiting.take_if(|(_, log_end)| read >= *log_end) else {
            return Ok(false);
        };
        callback.run(&self.lua);
        Ok(true)
    }

    fn keep_waiting(&mut self, callback: Callback) -> mlua::Result<()> {
        self.waiting = Some((callback, host(&self.lua)?.log_end));
        Ok(())
    }

    /// Run one task, but only once every row we appended was read. So deferred
    /// work and a program's output find the effects of all that was sent
    /// before.
    fn run_task(&mut self) -> mlua::Result<bool> {
        let task = {
            if !self.has_all_rows()? {
                return Ok(false);
            }
            host_mut(&self.lua)?.tasks.pop_front()
        };
        match task {
            None => return Ok(false),
            Some(Task::Observed(observation)) => spawn::observed(&self.lua, observation)?,
            Some(Task::Deferred(callback)) => {
                if let Err(error) = callback.call::<()>(()) {
                    callback_error::raised(&self.lua, "deferred task", &error);
                }
            }
        }
        Ok(true)
    }

    /// Whether every row we appended has come back.
    fn has_all_rows(&self) -> mlua::Result<bool> {
        Ok(self.rows.len() >= host(&self.lua)?.log_end)
    }

    fn sleep(&mut self) -> Woken {
        let free = self.waiting.is_none();
        tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                frame = self.told.recv() => frame.map_or(Woken::EngineGone, Woken::Told),
                Some(callback) = self.called.recv(), if free => Woken::Called(callback),
            }
        })
    }

    /// Keep a row, or make a task of what a program did.
    fn take(&mut self, frame: BusFrame) -> mlua::Result<()> {
        let out_of_order = |what: &str| mlua::Error::runtime(format!("{what} came out of order"));
        match frame {
            BusFrame::Entry { position, row } => {
                if position.get() != self.rows.len() + 1 {
                    return Err(out_of_order("a row"));
                }
                self.rows
                    .push(serde_json::from_str(&row).map_err(mlua::Error::external)?);
            }
            BusFrame::Observation {
                through,
                observation,
            } => {
                if through != self.rows.len() {
                    return Err(out_of_order("a program's output"));
                }
                host_mut(&self.lua)?
                    .tasks
                    .push_back(Task::Observed(observation));
            }
            BusFrame::Published { .. }
            | BusFrame::Reading { .. }
            | BusFrame::ProcessResult { .. } => return Err(out_of_order("an answer")),
        }
        Ok(())
    }
}

enum Woken {
    Told(BusFrame),
    Called(Callback),
    EngineGone,
}
