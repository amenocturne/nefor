//! Private Lua executor slice. An explicit child entry supplies the broker's
//! owned stdio halves and the Lua chunk; this module neither spawns nor looks
//! up a process, owns no log, and is not on any installed launch route.

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use mlua::{Lua, LuaSerdeExt, Table};
use serde_json::{Map, Value};
use tokio::{sync::Mutex, time::Instant};

use crate::ncp::{
    executor_append::{AppendOutcome, UnknownReason},
    executor_stdio::{ExecutorStdio, StdioEnd},
    transport::{BoxedReader, BoxedWriter},
};

#[derive(Debug)]
pub enum LuaExecutorEnd {
    ChunkReturned,
    Transport(StdioEnd),
}

/// Run one Lua chunk and its append/delivery bindings. The chunk pulls raw
/// deliveries in wire order and decides how to fold history; receipts never
/// enter that stream. No Lua callback can run implicitly while an append waits.
/// The result describes only local execution, not child wait or broker drain.
pub async fn run(
    reader: BoxedReader,
    writer: BoxedWriter,
    name: &str,
    source: &str,
    append_budget: Duration,
    delivery_capacity: NonZeroUsize,
) -> mlua::Result<LuaExecutorEnd> {
    let (driver, append, deliveries) = ExecutorStdio::new(reader, writer, delivery_capacity);
    let lua = Lua::new();
    let nefor = lua.create_table()?;
    super::bindings::install_json(&lua, &nefor)?;
    let executor = lua.create_table()?;
    let append = Arc::new(append);

    executor.set(
        "append",
        lua.create_async_function(move |lua, event: Table| {
            let append = Arc::clone(&append);
            let event = lua.from_value::<Map<String, Value>>(mlua::Value::Table(event));
            async move {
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
    executor.set(
        "next_delivery",
        lua.create_async_function(move |_, ()| {
            let deliveries = Arc::clone(&deliveries);
            async move {
                let mut queue = deliveries
                    .try_lock()
                    .map_err(|_| mlua::Error::runtime("another Lua delivery read is pending"))?;
                Ok(queue.recv().await)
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
            // EOF can be what resolves the current Lua call. Let Lua observe
            // unknown and drain deliveries already accepted by the FIFO.
            chunk.await?;
            Ok(LuaExecutorEnd::Transport(end))
        }
        result = &mut chunk => {
            result?;
            Ok(LuaExecutorEnd::ChunkReturned)
        }
    }
}
