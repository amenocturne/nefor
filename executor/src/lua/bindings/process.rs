use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mlua::{Function, Lua, RegistryKey, Table};

use super::super::callback_error::raised;
use tokio::sync::mpsc;

/// Work queued by native tasks for the Lua executor to invoke.
pub enum RuntimeCallback {
    Timer {
        handler: RegistryKey,
        canceled: Arc<AtomicBool>,
    },
    ProcessLine {
        handler: Arc<RegistryKey>,
        line: String,
        stream: &'static str,
    },
}

pub type RuntimeCallbackSender = mpsc::UnboundedSender<RuntimeCallback>;
pub type RuntimeCallbackReceiver = mpsc::UnboundedReceiver<RuntimeCallback>;
pub fn install_process(
    lua: &Lua,
    nefor_tbl: &Table,
    runtime_callbacks: RuntimeCallbackSender,
) -> mlua::Result<()> {
    let process = lua.create_table()?;
    super::unix_lines::install(lua, &process, runtime_callbacks.clone())?;

    let timer_callbacks = runtime_callbacks;
    process.set(
        "after",
        lua.create_function(move |lua, (delay_ms, callback): (u32, Function)| {
            let handler = lua.create_registry_value(callback)?;
            let canceled = Arc::new(AtomicBool::new(false));
            let elapsed = RuntimeCallback::Timer {
                handler,
                canceled: Arc::clone(&canceled),
            };
            let callbacks = timer_callbacks.clone();
            let at = tokio::time::Instant::now() + Duration::from_millis(u64::from(delay_ms));
            let timer = tokio::spawn(async move {
                tokio::time::sleep_until(at).await;
                let _ = callbacks.send(elapsed);
            });
            lua.create_function(move |_, ()| {
                // A timer can already be queued when the owner cancels it.
                canceled.store(true, Ordering::Relaxed);
                timer.abort();
                Ok(())
            })
        })?,
    )?;

    nefor_tbl.set("process", process)?;
    Ok(())
}

/// Run a bounded turn of native callbacks on the VM owner, never on a reader task.
pub(crate) fn invoke_callback_turn(
    lua: &Lua,
    callbacks: &mut RuntimeCallbackReceiver,
    first: RuntimeCallback,
) {
    const MAX_CALLBACKS_PER_TURN: usize = 256;
    invoke_runtime_callback(lua, first);
    for _ in 1..MAX_CALLBACKS_PER_TURN {
        let Ok(callback) = callbacks.try_recv() else {
            break;
        };
        invoke_runtime_callback(lua, callback);
    }
}

pub fn invoke_runtime_callback(lua: &Lua, callback: RuntimeCallback) {
    match callback {
        RuntimeCallback::Timer { handler, canceled } => {
            if !canceled.load(Ordering::Relaxed) {
                let result = lua
                    .registry_value::<Function>(&handler)
                    .and_then(|f| f.call::<()>(()));
                if let Err(error) = result {
                    raised(lua, "timer", &error);
                }
            }
        }
        RuntimeCallback::ProcessLine {
            handler,
            line,
            stream,
        } => invoke_line_handler(lua, &handler, &line, stream),
    }
}

fn invoke_line_handler(lua: &Lua, key: &RegistryKey, line: &str, which: &str) {
    let func: Function = match lua.registry_value(key) {
        Ok(f) => f,
        Err(e) => {
            tracing::error!(error = %e, handler = which, "process handler missing from registry");
            return;
        }
    };
    if let Err(error) = func.call::<()>(line.to_owned()) {
        raised(lua, which, &error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Lua, RuntimeCallbackReceiver) {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        let (callback_tx, callback_rx) = mpsc::unbounded_channel();
        install_process(&lua, &nefor, callback_tx).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        (lua, callback_rx)
    }

    #[tokio::test]
    async fn timer_cancellation_suppresses_queued_owner_callback() {
        let (lua, mut callbacks) = setup();
        lua.load("called = 0; cancel = nefor.process.after(1, function() called = called + 1 end)")
            .exec()
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
            .await
            .unwrap()
            .unwrap();
        lua.load("cancel(); nefor.process.after(1, function() called = called + 1 end)")
            .exec()
            .unwrap();
        invoke_runtime_callback(&lua, first);
        assert_eq!(lua.globals().get::<u32>("called").unwrap(), 0);
        let second = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
            .await
            .unwrap()
            .unwrap();
        invoke_runtime_callback(&lua, second);
        assert_eq!(lua.globals().get::<u32>("called").unwrap(), 1);
    }
}
