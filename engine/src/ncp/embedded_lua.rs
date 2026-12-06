//! Adapts the in-process Lua VM to the shared broker's dispatch turns.
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use nefor_protocol::PluginName;

use super::broker::{
    Broker, BrokerOps, BrokerShared, DispatchLog, EmbeddedDispatch, ShutdownRequest,
};
use nefor_lua_executor::events::{EventName, EventPayload, SHUTDOWN};
use nefor_lua_executor::lua::bindings::{process::RuntimeCallbackReceiver, EngineOps, SendTarget};
use nefor_lua_executor::lua::LuaHost;
use nefor_protocol::event_log::LogEntry;
use nefor_protocol::executor_boot::SEED_UNAVAILABLE;
use nefor_protocol::frame::AdmissionError;

impl EngineOps for BrokerOps {
    fn seed_log(&self, entries: Vec<LogEntry>) -> mlua::Result<()> {
        if self.try_seed_log(entries) {
            Ok(())
        } else {
            Err(mlua::Error::runtime(SEED_UNAVAILABLE))
        }
    }

    fn bus_log_len(&self) -> usize {
        self.bus_log_len()
    }

    fn request_shutdown(&self, code: i32, reason: String, grace_ms: u64) {
        self.request_shutdown(code, reason, grace_ms);
    }

    fn plugins(&self) -> Vec<PluginName> {
        self.plugins()
    }

    fn send(&self, target: SendTarget, payload: String) -> Result<usize, AdmissionError> {
        let target = match target {
            SendTarget::Broadcast => None,
            SendTarget::Targeted(name) => Some(name),
        };
        self.append(target, payload)
    }

    fn deliver(&self, target: PluginName, payload: String) -> Result<(), AdmissionError> {
        self.deliver(target, payload)
    }

    fn deliver_batch(
        &self,
        target: PluginName,
        payloads: Vec<String>,
    ) -> Result<(), AdmissionError> {
        self.deliver_batch(target, payloads)
    }
}

struct EmbeddedLua {
    host: LuaHost,
    callbacks: RuntimeCallbackReceiver,
    // The VM keeps its own current_log table. Copy only its unseen suffix.
    mirrored_count: usize,
}

impl EmbeddedLua {
    fn pending_log_entries(&self, log: DispatchLog<'_>) -> usize {
        log.len().saturating_sub(self.mirrored_count)
    }
}

impl EmbeddedDispatch for EmbeddedLua {
    fn peer_batch(&self, name: &PluginName, lines: &[String]) {
        if let Err(e) = self.host.invoke_from_plugin_batch(name.as_str(), lines) {
            tracing::error!(error = %e, peer = %name, "invoke_from_plugin_batch errored at VM level");
        }
    }

    fn dispatch_pending(&self, log: DispatchLog<'_>) -> bool {
        self.pending_log_entries(log) > 0 || self.host.subscriptions_pending(self.mirrored_count)
    }

    /// Route new entries to `dispatch`, then let subscribers catch up through
    /// that same log index. Registration alone can require another pass:
    /// a handler added during delivery starts at zero and must not need
    /// an unrelated append to get unstuck.
    ///
    /// Keep the fixed cascade cap for callbacks that keep publishing or
    /// registering more handlers. The run loop resumes pending dispatch
    /// even when the inbound channel is quiet.
    fn drain_dispatch(&mut self, log: DispatchLog<'_>) {
        for _ in 0..8 {
            let start = self.mirrored_count;
            let new_entries = log.read(start..);
            let end = start + new_entries.len();
            if !new_entries.is_empty() {
                self.mirrored_count = end;
                if let Err(e) = self.host.invoke_dispatch(&new_entries) {
                    tracing::error!(error = %e, "dispatch invocation errored at VM level");
                }
            } else if !self.host.subscriptions_pending(end) {
                return;
            }

            self.host.dispatch_subscriptions(end, |range| {
                if range.start >= start {
                    (&new_entries[range.start - start..range.end - start]).into()
                } else {
                    // Read canonical history, not the mutable Lua dispatch mirror.
                    log.read(range).into()
                }
            });
        }
        // Drop a breadcrumb if we hit the cascade cap so the operator
        // notices a runaway dispatch rather than silently masking it.
        let subscriptions_pending = self.host.subscriptions_pending(self.mirrored_count);
        let pending = self.pending_log_entries(log);
        if pending > 0 || subscriptions_pending {
            tracing::warn!(
                pending,
                subscriptions_pending,
                "drain_pending_dispatch: cascade cap reached; \
                 remaining work will be drained on next tick"
            );
        }
    }

    fn poll_callback_turn(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self.callbacks.poll_recv(cx) {
            Poll::Ready(Some(first)) => {
                self.host
                    .invoke_runtime_callback_turn(&mut self.callbacks, first);
                Poll::Ready(())
            }
            Poll::Pending | Poll::Ready(None) => Poll::Pending,
        }
    }

    fn has_deferred_work(&self) -> bool {
        self.host.has_cooperative_tasks()
    }

    fn run_deferred_work(&self) {
        if let Err(error) = self.host.run_one_cooperative_task() {
            tracing::error!(error = %error, "cooperative Lua task errored at VM level");
        }
    }

    fn has_runtime_processes(&self) -> bool {
        self.host.active_runtime_processes() != 0
    }

    fn notify_shutdown(&self) {
        self.host
            .events_bus()
            .emit(&EventName::from(SHUTDOWN), EventPayload::None);
    }

    fn terminate_runtime_processes(&self) {
        self.host.terminate_runtime_processes();
    }

    fn cli_shutdown_request(&self, name: &str, args: &[String]) -> Option<ShutdownRequest> {
        let (code, reason) = match self.host.invoke_cli(name, args) {
            Ok(0) => return None,
            Ok(code) => (code, "cli returned"),
            Err(e) => {
                tracing::error!(plugin = %name, error = %e, "cli function failed");
                (1, "cli failed")
            }
        };
        Some(ShutdownRequest {
            code,
            reason: reason.into(),
            grace_ms: 2000,
        })
    }
}

impl Broker {
    /// Construct the embedded broker. The host must have its dispatch function cached.
    pub fn new(shared: Arc<Mutex<BrokerShared>>, mut host: LuaHost) -> Self {
        let callbacks = host.take_runtime_callbacks();
        Self::with_dispatch(
            shared,
            Some(Box::new(EmbeddedLua {
                host,
                callbacks,
                mirrored_count: 0,
            })),
        )
    }

    /// CLI-dispatch entry point. Drives the broker as in [`Broker::run`],
    /// but invokes the named plugin's `cli` function before entering the
    /// loop. Returns the exit code requested via `nefor.engine.shutdown`
    /// (defaults to 0 if the cli returns naturally without calling exit
    /// and broker shutdown happens via plugin disconnect / ctrl_c).
    ///
    /// Invocation ordering:
    /// 1. Attach was already done by the caller (subprocess plugins
    ///    spawned + transports wired).
    /// 2. Call `invoke_cli(name, args)`. Synchronous. The cli function
    ///    may register handlers via `nefor.bus.on_event`, send
    ///    envelopes via `nefor.engine.send`, block on
    ///    `nefor.io.read_line`, and finally call `nefor.engine.shutdown`.
    /// 3. Drive the run loop. Any handlers registered by the cli
    ///    function fire as plugin lines arrive; an `engine.shutdown` call
    ///    (made by the cli itself or any handler) triggers shutdown.
    pub async fn run_with_cli_dispatch(self, name: &str, args: &[String]) -> i32 {
        // The cli function runs on the main thread, holding the Lua VM
        // mutex. This is fine because the broker hasn't entered its run
        // loop yet — plugin lines queue in inbound_rx and are processed
        // once we drop into `run`.
        let Some(host) = &self.embedded else {
            tracing::error!("embedded CLI dispatch requires a Lua host");
            return 1;
        };
        if let Some(request) = host.cli_shutdown_request(name, args) {
            self.request_local_shutdown_if_unset(request);
        }
        let exit = self.requested_exit_code_handle();
        let _ = self.run().await;
        let (code, fired) = exit;
        if fired.load(std::sync::atomic::Ordering::SeqCst) {
            code.load(std::sync::atomic::Ordering::SeqCst)
        } else {
            0
        }
    }
}
