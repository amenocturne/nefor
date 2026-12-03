//! Private Lua executor slice. An explicit child entry supplies the broker's
//! owned stdio halves and the Lua chunk; this module neither spawns nor looks
//! up a process, owns no log, and is not on any installed launch route.

use std::{
    num::NonZeroUsize,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use mlua::{Lua, LuaSerdeExt, Table};
use serde_json::{Map, Value};
use tokio::{sync::Mutex, time::Instant};

use crate::{events::EventBus, paths::DataDir};

use super::{bindings::StdinPump, vm::install_nefor_surface};

use crate::ncp::{
    executor_append::{AppendOutcome, UnknownReason},
    executor_replay::{LogFrame, ReplayCursor},
    executor_stdio::{ExecutorStdio, StdioEnd},
    transport::{BoxedReader, BoxedWriter},
};

#[derive(Debug)]
pub enum LuaExecutorEnd {
    ChunkReturned,
    Transport(StdioEnd),
}

pub struct ExecutorConfig {
    pub data_dir: DataDir,
    pub engine_executable: PathBuf,
    pub append_budget: Duration,
    pub delivery_capacity: NonZeroUsize,
}

/// Run a Lua chunk against an explicitly declared log-stream connection.
/// Historical rows can be folded but cannot append. The snapshot marker
/// enables appends only once the chunk has consumed the complete prefix.
/// No Lua callback can run implicitly while an append waits.
/// The result describes only local execution, not child wait or broker drain.
pub async fn run(
    reader: BoxedReader,
    writer: BoxedWriter,
    name: &str,
    source: &str,
    config: ExecutorConfig,
) -> mlua::Result<LuaExecutorEnd> {
    let (driver, append, deliveries) = ExecutorStdio::new(reader, writer, config.delivery_capacity);
    let lua = Lua::new();
    let nefor = install_nefor_surface(
        &lua,
        config.data_dir,
        move || config.engine_executable.canonicalize(),
        Arc::new(EventBus::new()),
        Arc::new(std::sync::Mutex::new(StdinPump::empty())),
    )?;
    let append_budget = config.append_budget;
    let executor = lua.create_table()?;
    let append = Arc::new(append);
    let cursor = Arc::new(std::sync::Mutex::new(ReplayCursor::default()));
    let ended = Arc::new(AtomicBool::new(false));
    let append_cursor = Arc::clone(&cursor);
    let append_ended = Arc::clone(&ended);

    executor.set(
        "append",
        lua.create_async_function(move |lua, event: Table| {
            let append = Arc::clone(&append);
            let live = append_cursor.lock().is_ok_and(|cursor| cursor.is_live());
            let ended = Arc::clone(&append_ended);
            let event = lua.from_value::<Map<String, Value>>(mlua::Value::Table(event));
            async move {
                if !live || ended.load(Ordering::Relaxed) {
                    return Ok((
                        None,
                        Some("not_submitted"),
                        Some("ordered log is not live".into()),
                    ));
                }
                let deadline = Instant::now() + append_budget;
                match append.append(event?, deadline).await {
                    Ok(AppendOutcome::Appended(position)) => Ok((Some(position.get()), None, None)),
                    Ok(AppendOutcome::Rejected(reason)) => {
                        Ok((None, Some("rejected"), Some(reason)))
                    }
                    Ok(AppendOutcome::Unknown(reason)) => Ok((
                        None,
                        Some("unknown"),
                        Some(
                            match reason {
                                UnknownReason::Deadline => "deadline",
                                UnknownReason::Disconnected => "disconnected",
                            }
                            .into(),
                        ),
                    )),
                    Err(error) => Ok((None, Some("not_submitted"), Some(error.to_string()))),
                }
            }
        })?,
    )?;
    let deliveries = Arc::new(Mutex::new(deliveries));
    let log_ended = Arc::clone(&ended);
    executor.set(
        "next_log",
        lua.create_async_function(move |lua, ()| {
            let deliveries = Arc::clone(&deliveries);
            let cursor = Arc::clone(&cursor);
            let ended = Arc::clone(&log_ended);
            async move {
                let mut queue = deliveries
                    .try_lock()
                    .map_err(|_| mlua::Error::runtime("another Lua delivery read is pending"))?;
                let wire = queue.recv().await;
                let frame = if ended.load(Ordering::Relaxed) {
                    None
                } else {
                    wire.as_deref().and_then(LogFrame::decode)
                };
                let mut cursor = cursor
                    .lock()
                    .map_err(|_| mlua::Error::runtime("ordered log cursor poisoned"))?;
                if !cursor.observe(frame.as_ref()) {
                    return Err(mlua::Error::runtime(
                        "ordered executor log interrupted or invalid",
                    ));
                }
                lua.to_value(&frame)
            }
        })?,
    )?;
    nefor.set("executor", executor)?;
    lua.globals().set("nefor", nefor)?;

    let chunk = lua.load(source).set_name(name).exec_async();
    tokio::pin!(chunk);
    tokio::select! {
        biased;
        end = driver.run() => {
            // EOF can resolve a pending append as unknown. Do not expose a
            // queued replay prefix as usable after detecting transport loss.
            ended.store(true, Ordering::Relaxed);
            chunk.await?;
            Ok(LuaExecutorEnd::Transport(end))
        }
        result = &mut chunk => {
            result?;
            Ok(LuaExecutorEnd::ChunkReturned)
        }
    }
}
