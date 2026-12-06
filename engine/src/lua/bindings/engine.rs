//! Outbound paths from Lua: publication and direct delivery.
//!
//! Dispatch (`init.lua`'s `function dispatch(current_log) ... end`) is
//! the policy engine. Two structurally different operations live here:
//!
//! * [`send`](EngineOps::send) — **emission**. The Lua caller is publishing
//!   a new envelope onto the bus. The broker stamps it as `Origin::Step`,
//!   appends a [`LogEntry`](nefor_protocol::event_log::LogEntry), and writes the line
//!   to the target peer (broadcast = every connected peer). One emission,
//!   one log entry. Lua exposes this as `nefor.engine.send(payload, target?)`
//!   or `nefor.engine.try_send(payload, target?)` to return admission errors as values.
//! * [`deliver`](EngineOps::deliver) — **delivery**. The Lua caller is
//!   forwarding an emission that's already been logged (e.g. ncp.lua's
//!   per-peer fan-out of a plugin's broadcast event). The broker writes
//!   to the named peer's stdin without appending a new log entry.
//!   Targeted only — broadcast belongs to `send`. Lua exposes this as
//!   `nefor.engine.deliver(peer, payload)`.
//! * [`deliver_batch`](EngineOps::deliver_batch) — **lossless delivery**.
//!   Writes an ordered batch to one peer without subjecting its lines to
//!   the bounded live-traffic overflow policy. Lua exposes this as
//!   `nefor.engine.deliver_batch(peer, payloads)` for finite replay bursts.
//!
//! This split keeps the bus log canonical: a "1 emission → 1 entry"
//! invariant. Without it the dispatch hook's per-peer fan-out for a
//! single broadcast emission would synthesize N step entries — meaning
//! late attachers couldn't replay step-origin entries (the filter would
//! re-deliver every fan-out copy).
//!
//! This module validates argument shape, wraps the target in a
//! [`SendTarget`] enum (no stringly-typed "target or empty" state), and
//! delegates the actual routing to an [`EngineOps`] trait. The production
//! implementation wires to the broker + event log; the test implementation
//! records calls for assertion.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use mlua::{Lua, RegistryKey, Table, Value};
use nefor_protocol::frame::{admit_frame, AdmissionError};

pub type CooperativeTasks = Arc<Mutex<VecDeque<RegistryKey>>>;
use mlua::LuaSerdeExt;
use nefor_protocol::event_log::LogEntry;
use nefor_protocol::{Envelope, PluginName, Timestamp};

/// Outbound routing decision produced by a dispatch call.
///
/// Enum rather than `Option<PluginName>` so the intent (broadcast vs
/// targeted) is self-documenting at use sites and new variants (e.g., a
/// future "reply to origin") can be added without touching callers that
/// already pattern-match exhaustively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTarget {
    /// Broadcast to all connected plugins.
    Broadcast,
    /// Deliver only to the named plugin.
    Targeted(PluginName),
}

/// Engine-side routing surface the Lua `nefor.engine.send` binding calls into.
///
/// Production wiring lives in the broker (I3+); tests pass a recording
/// implementation. Kept `Send + Sync` because the Lua VM is shared across
/// tasks via mlua's `send` feature.
pub trait EngineOps: Send + Sync {
    /// Number of entries already appended to the canonical bus log.
    /// Standalone hosts without a broker have no canonical log.
    fn bus_log_len(&self) -> usize {
        0
    }

    /// Seed the empty ordered log without ordinary live publication.
    fn seed_log(&self, _entries: Vec<LogEntry>) -> mlua::Result<()> {
        Err(mlua::Error::runtime("no broker log to seed"))
    }

    /// Emit `payload` onto the bus and route to `target`.
    ///
    /// Returns the appended Step's one-based position in the canonical log.
    /// Admission failures happen before publication; routing happens later.
    fn send(&self, target: SendTarget, payload: String) -> Result<usize, AdmissionError>;

    /// Forward `payload` to one peer's stdin **without** appending a log
    /// entry.
    ///
    /// Used by the dispatch hook's per-peer fan-out: when ncp.lua receives
    /// a broadcast emission from one plugin and routes copies to every
    /// other connected peer, each copy is a delivery, not a new emission.
    /// The original emission already produced its single canonical log
    /// entry at ingress (Origin::Plugin). Logging the fan-out copies as
    /// well would muddy the log — replaying step-origin entries to late
    /// attachers would double-deliver every event.
    ///
    /// Returns a typed admission/enqueue error. Success is not peer consumption.
    fn deliver(&self, _target: PluginName, _payload: String) -> Result<(), AdmissionError> {
        Ok(())
    }

    /// Forward a finite ordered batch to one peer without logging it and
    /// without applying the ordinary live-delivery overflow policy.
    ///
    /// The default preserves compatibility for recording implementations;
    /// production overrides this to enqueue the batch atomically so later
    /// sends and connection close cannot overtake it.
    fn deliver_batch(
        &self,
        target: PluginName,
        payloads: Vec<String>,
    ) -> Result<(), AdmissionError> {
        let payloads = payloads
            .into_iter()
            .map(admit_frame)
            .collect::<Result<Vec<_>, _>>()?;
        for payload in payloads {
            self.deliver(target.clone(), payload)?;
        }
        Ok(())
    }

    /// Snapshot the names of plugins currently connected to the engine.
    ///
    /// Used by `examples/nefor-agent/ncp.lua` to implement broadcast-minus-sender: NCP
    /// broadcast excludes the sender, while `nefor.engine.send` broadcast
    /// reaches every plugin. Lua enumerates the set and issues N-1 targeted
    /// sends instead.
    fn plugins(&self) -> Vec<PluginName>;

    /// Request engine shutdown. The first request accepted by the broker owns
    /// the exit code, reason, and one cooperative grace deadline; later
    /// requests are ignored.
    fn request_shutdown(&self, _code: i32, _reason: String, _grace_ms: u64) {}
}

fn admission_result<T>(
    lua: &Lua,
    result: Result<T, AdmissionError>,
) -> mlua::Result<(Option<T>, Option<Table>)> {
    match result {
        Ok(value) => Ok((Some(value), None)),
        Err(error) => {
            let value = lua.create_table()?;
            value.set("code", error.kind())?;
            value.set("message", error.to_string())?;
            Ok((None, Some(value)))
        }
    }
}

fn parse_send_args(
    binding: &str,
    args: mlua::Variadic<Value>,
) -> mlua::Result<(SendTarget, String)> {
    let payload = match args.first() {
        Some(Value::String(s)) => s.to_str()?.to_owned(),
        Some(other) => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: payload must be a string (got {})",
                other.type_name(),
            )));
        }
        None => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: payload required (first argument must be a string)",
            )));
        }
    };
    let target = match args.get(1) {
        None | Some(Value::Nil) => SendTarget::Broadcast,
        Some(Value::String(s)) => {
            let name = PluginName::new(s.to_str()?.to_owned())
                .map_err(|e| mlua::Error::runtime(format!("nefor.engine.{binding}: {e}")))?;
            SendTarget::Targeted(name)
        }
        Some(other) => {
            return Err(mlua::Error::runtime(format!(
                "nefor.engine.{binding}: target must be a string or nil (got {})",
                other.type_name(),
            )));
        }
    };
    Ok((target, payload))
}

pub(crate) fn install_local_engine(
    lua: &Lua,
    engine: &Table,
    engine_executable: impl Fn() -> std::io::Result<std::path::PathBuf> + Send + Sync + 'static,
) -> mlua::Result<()> {
    super::exec::install_exec(lua, engine)?;
    let version = lua.create_function(|_, _: ()| Ok(nefor_launch::version::FULL_VERSION))?;
    engine.set("version", version)?;
    engine.set(
        "executable",
        lua.create_function(move |_, _: ()| match engine_executable() {
            Ok(path) => Ok((path.into_os_string().into_string().ok(), None)),
            Err(err) => Ok((None, Some(err.to_string()))),
        })?,
    )?;
    // nefor.engine.now() returns an ISO-8601 timestamp with millisecond
    // precision — the wire format spec §3 requires for the `ts` field.
    // Example agent's NCP module uses this to stamp outbound envelopes with the
    // engine's authoritative clock. Exposed from here rather than leaving
    // Lua to build its own timestamp because Lua's stdlib has no millisecond
    // precision and no UTC helper.
    let now_fn = lua.create_function(|_, _: ()| Ok(Timestamp::now().to_iso8601()))?;
    engine.set("now", now_fn)?;

    engine.set(
        "cwd",
        lua.create_function(|_, _: ()| {
            Ok(std::env::current_dir()
                .ok()
                .map(|path| path.to_string_lossy().into_owned()))
        })?,
    )?;

    Ok(())
}

pub(crate) fn install_plugin_list(
    lua: &Lua,
    engine: &Table,
    names: impl Fn(&Lua) -> mlua::Result<Vec<PluginName>> + Send + 'static,
) -> mlua::Result<()> {
    let plugins_fn = lua.create_function(move |lua, _: ()| {
        let names = names(lua)?;
        let arr = lua.create_table()?;
        for (i, name) in names.into_iter().enumerate() {
            // Lua arrays are 1-indexed; the Lua caller iterates with ipairs.
            arr.set(i + 1, lua.create_string(name.as_str())?)?;
        }
        Ok(arr)
    })?;
    engine.set("plugins", plugins_fn)
}

pub(crate) fn install_defer(
    lua: &Lua,
    engine: &Table,
    cooperative_tasks: CooperativeTasks,
) -> mlua::Result<()> {
    let task_lua = lua.clone();
    let defer_fn = lua.create_function(move |_, callback: Value| {
        let Value::Function(callback) = callback else {
            return Err(mlua::Error::runtime(
                "nefor.engine.defer: callback must be a function",
            ));
        };
        let key = task_lua.create_registry_value(callback)?;
        let mut tasks = cooperative_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.push_back(key);
        Ok(())
    })?;
    engine.set("defer", defer_fn)
}

pub(crate) fn install_delivery(
    lua: &Lua,
    engine: &Table,
    single: impl Fn(&Lua, PluginName, String) -> mlua::Result<()> + mlua::MaybeSend + 'static,
    batch: impl Fn(&Lua, PluginName, Vec<String>) -> mlua::Result<()> + mlua::MaybeSend + 'static,
) -> mlua::Result<()> {
    // nefor.engine.deliver(peer, payload) — write `payload` to one peer's
    // stdin without appending a log entry. Used by the dispatch hook's
    // per-peer fan-out (the original emission already produced its
    // canonical Plugin entry at ingress). Targeted only — there is no
    // broadcast variant because a fan-out call site always names one
    // peer at a time. See module-level docstring for the send vs deliver
    // split.
    let deliver_fn = lua.create_function(move |lua, args: mlua::Variadic<Value>| {
        let peer = match args.first() {
            Some(Value::String(s)) => {
                let raw = s.to_str()?.to_owned();
                PluginName::new(raw)
                    .map_err(|e| mlua::Error::runtime(format!("nefor.engine.deliver: {e}")))?
            }
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver: peer must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver: peer required (first argument must be a string)",
                ));
            }
        };
        let payload = match args.get(1) {
            Some(Value::String(s)) => s.to_str()?.to_owned(),
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver: payload must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver: payload required (second argument must be a string)",
                ));
            }
        };
        single(lua, peer, payload)
    })?;
    engine.set("deliver", deliver_fn)?;

    // nefor.engine.deliver_batch(peer, payloads) — ordered, lossless
    // delivery for finite replay bursts. This is deliberately separate
    // from `deliver`: ordinary live traffic retains its bounded
    // drop-oldest queue semantics.
    let deliver_batch_fn = lua.create_function(move |lua, args: mlua::Variadic<Value>| {
        let peer = match args.first() {
            Some(Value::String(s)) => {
                let raw = s.to_str()?.to_owned();
                PluginName::new(raw)
                    .map_err(|e| mlua::Error::runtime(format!("nefor.engine.deliver_batch: {e}")))?
            }
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver_batch: peer must be a string (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver_batch: peer required (first argument must be a string)",
                ));
            }
        };
        let payload_table = match args.get(1) {
            Some(Value::Table(table)) => table,
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.engine.deliver_batch: payloads must be a table (got {})",
                    other.type_name(),
                )));
            }
            None => {
                return Err(mlua::Error::runtime(
                    "nefor.engine.deliver_batch: payloads required (second argument must be a table)",
                ));
            }
        };
        let mut payloads = Vec::with_capacity(payload_table.raw_len());
        for index in 1..=payload_table.raw_len() {
            match payload_table.raw_get::<Value>(index)? {
                Value::String(s) => payloads.push(s.to_str()?.to_owned()),
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "nefor.engine.deliver_batch: payload at index {index} must be a string (got {})",
                        other.type_name(),
                    )));
                }
            }
        }
        batch(lua, peer, payloads)
    })?;
    engine.set("deliver_batch", deliver_batch_fn)?;

    Ok(())
}

// The inner Result is native admission. The outer error must not be
// rendered as a legacy rejection (e.g. a submitted send without a receipt).
pub(crate) fn install_send(
    lua: &Lua,
    engine: &Table,
    send: impl Fn(&Lua, SendTarget, String) -> mlua::Result<Result<usize, AdmissionError>>
        + Send
        + Sync
        + 'static,
) -> mlua::Result<()> {
    let send = Arc::new(send);
    let plain = Arc::clone(&send);
    engine.set(
        "send",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("send", args)?;
            plain(lua, target, payload)?.map_err(mlua::Error::external)?;
            Ok(())
        })?,
    )?;
    let boolean = Arc::clone(&send);
    engine.set(
        "try_send",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("try_send", args)?;
            admission_result(lua, boolean(lua, target, payload)?.map(|_| true))
        })?,
    )?;
    engine.set(
        "try_send_indexed",
        lua.create_function(move |lua, args: mlua::Variadic<Value>| {
            let (target, payload) = parse_send_args("try_send_indexed", args)?;
            admission_result(lua, send(lua, target, payload)?)
        })?,
    )?;
    engine.set(
        "error_kind",
        lua.create_function(|_, value: Value| {
            fn classify(error: &mlua::Error) -> Option<&'static str> {
                match error {
                    mlua::Error::ExternalError(error) => error
                        .downcast_ref::<AdmissionError>()
                        .map(AdmissionError::kind),
                    mlua::Error::CallbackError { cause, .. } => classify(cause),
                    _ => None,
                }
            }
            Ok(match value {
                Value::Error(error) => classify(&error),
                _ => None,
            })
        })?,
    )
}

pub(crate) fn install_seed(
    lua: &Lua,
    engine: &Table,
    seed: impl Fn(Vec<LogEntry>) -> mlua::Result<()> + Send + 'static,
) -> mlua::Result<()> {
    engine.set(
        "check_log_entry",
        lua.create_function(|lua, row: Value| {
            let _: LogEntry = lua.from_value(row)?;
            Ok(())
        })?,
    )?;

    engine.set(
        "seed_log",
        lua.create_function(move |lua, rows: Table| {
            let mut entries = Vec::new();
            for row in rows.sequence_values::<Value>() {
                let mut entry: LogEntry = lua.from_value(row?)?;
                entry.historical = true;
                entries.push(entry);
            }
            seed(entries)
        })?,
    )
}

// A local framing check only: the broker still owns publication.
pub(crate) fn install_check_frame(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    engine.set(
        "check_frame",
        lua.create_function(|lua, args: mlua::Variadic<Value>| {
            let (_, payload) = parse_send_args("check_frame", args)?;
            admission_result(lua, admit_frame(payload).map(|_| true))
        })?,
    )
}

// Opt-in check for Lua compositions that prepare stamped NCP output.
// The string bus itself deliberately does not require NCP envelopes.
pub(crate) fn install_check_ncp_envelope(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    engine.set(
        "check_ncp_envelope",
        lua.create_function(|_, payload: mlua::String| {
            let payload = payload.to_str()?;
            Ok(match Envelope::parse_line(payload.trim()) {
                Ok(_) => (true, None),
                Err(error) => (false, Some(error.to_string())),
            })
        })?,
    )
}

pub(crate) fn install_engine_ops(
    lua: &Lua,
    engine: &Table,
    ops: Arc<dyn EngineOps>,
) -> mlua::Result<()> {
    install_seed(lua, engine, {
        let ops = Arc::clone(&ops);
        move |entries| ops.seed_log(entries)
    })?;

    let ops_for_send = Arc::clone(&ops);
    install_send(lua, engine, move |_, target, payload| {
        Ok(ops_for_send.send(target, payload))
    })?;

    install_check_frame(lua, engine)?;

    install_check_ncp_envelope(lua, engine)?;

    let single_ops = Arc::clone(&ops);
    let batch_ops = Arc::clone(&ops);
    install_delivery(
        lua,
        engine,
        move |_, peer, payload| {
            single_ops
                .deliver(peer, payload)
                .map_err(mlua::Error::external)
        },
        move |_, peer, payloads| {
            batch_ops
                .deliver_batch(peer, payloads)
                .map_err(mlua::Error::external)
        },
    )?;

    let ops_for_plugins = Arc::clone(&ops);
    install_plugin_list(lua, engine, move |_| Ok(ops_for_plugins.plugins()))?;

    // nefor.engine.shutdown { code, reason, grace_ms } — composition-owned
    // shutdown policy. All fields are explicit; the broker applies first-request
    // semantics to the complete request.
    let ops_for_shutdown = Arc::clone(&ops);
    install_shutdown(lua, engine, move |_, code, reason, grace_ms| {
        ops_for_shutdown.request_shutdown(code, reason, grace_ms);
        Ok(())
    })?;

    Ok(())
}

pub(crate) fn install_shutdown(
    lua: &Lua,
    engine: &Table,
    submit: impl Fn(&Lua, i32, String, u64) -> mlua::Result<()> + mlua::MaybeSend + 'static,
) -> mlua::Result<()> {
    let shutdown_fn = lua.create_function(move |lua, request: Table| {
        let code = request
            .get::<i64>("code")
            .map_err(|_| mlua::Error::runtime("nefor.engine.shutdown: code must be an integer"))?;
        let code = i32::try_from(code).map_err(|_| {
            mlua::Error::runtime(format!(
                "nefor.engine.shutdown: code {code} does not fit in i32"
            ))
        })?;
        let reason = request
            .get::<String>("reason")
            .map_err(|_| mlua::Error::runtime("nefor.engine.shutdown: reason must be a string"))?;
        if reason.is_empty() {
            return Err(mlua::Error::runtime(
                "nefor.engine.shutdown: reason must not be empty",
            ));
        }
        let grace_ms = request.get::<i64>("grace_ms").map_err(|_| {
            mlua::Error::runtime("nefor.engine.shutdown: grace_ms must be a non-negative integer")
        })?;
        let grace_ms = u64::try_from(grace_ms).map_err(|_| {
            mlua::Error::runtime("nefor.engine.shutdown: grace_ms must be a non-negative integer")
        })?;
        submit(lua, code, reason, grace_ms)
    })?;
    engine.set("shutdown", shutdown_fn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordOps {
        calls: Mutex<Vec<(SendTarget, String)>>,
        deliveries: Mutex<Vec<(PluginName, String)>>,
        plugins: Mutex<Vec<PluginName>>,
        shutdown_request: Mutex<Option<(i32, String, u64)>>,
        // When set, deliver() returns Err with this message — lets tests
        // exercise the error surface without needing a real broker.
        deliver_err: Mutex<Option<String>>,
    }

    impl RecordOps {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                deliveries: Mutex::new(Vec::new()),
                plugins: Mutex::new(Vec::new()),
                shutdown_request: Mutex::new(None),
                deliver_err: Mutex::new(None),
            })
        }

        fn snapshot(&self) -> Vec<(SendTarget, String)> {
            self.calls.lock().unwrap().clone()
        }

        fn delivered(&self) -> Vec<(PluginName, String)> {
            self.deliveries.lock().unwrap().clone()
        }

        fn set_plugins(&self, names: Vec<PluginName>) {
            *self.plugins.lock().unwrap() = names;
        }

        fn set_deliver_err(&self, msg: &str) {
            *self.deliver_err.lock().unwrap() = Some(msg.to_owned());
        }

        fn shutdown_request(&self) -> Option<(i32, String, u64)> {
            self.shutdown_request.lock().unwrap().clone()
        }
    }

    impl EngineOps for RecordOps {
        fn send(&self, target: SendTarget, payload: String) -> Result<usize, AdmissionError> {
            let mut calls = self.calls.lock().unwrap();
            calls.push((target, payload));
            Ok(calls.len())
        }
        fn deliver(&self, target: PluginName, payload: String) -> Result<(), AdmissionError> {
            if let Some(e) = self.deliver_err.lock().unwrap().clone() {
                return Err(AdmissionError::Unavailable(e));
            }
            self.deliveries.lock().unwrap().push((target, payload));
            Ok(())
        }
        fn plugins(&self) -> Vec<PluginName> {
            self.plugins.lock().unwrap().clone()
        }
        fn request_shutdown(&self, code: i32, reason: String, grace_ms: u64) {
            *self.shutdown_request.lock().unwrap() = Some((code, reason, grace_ms));
        }
    }

    fn setup() -> (Lua, Arc<RecordOps>) {
        let lua = Lua::new();
        let ops = RecordOps::new();
        let nefor = lua.create_table().unwrap();
        let engine = lua.create_table().unwrap();
        install_local_engine(&lua, &engine, std::env::current_exe).unwrap();
        install_defer(&lua, &engine, Arc::new(Mutex::new(VecDeque::new()))).unwrap();
        install_engine_ops(&lua, &engine, ops.clone()).unwrap();
        nefor.set("engine", engine).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        (lua, ops)
    }

    #[test]
    fn cwd_is_the_process_working_directory() {
        let (lua, _ops) = setup();
        let cwd: String = lua.load("return nefor.engine.cwd()").eval().unwrap();
        assert_eq!(cwd, std::env::current_dir().unwrap().to_string_lossy());
    }

    #[test]
    fn engine_defer_queues_without_running_inline() {
        let (lua, _ops) = setup();
        lua.load(
            r#"
            deferred_ran = false
            nefor.engine.defer(function() deferred_ran = true end)
            "#,
        )
        .exec()
        .unwrap();
        let ran: bool = lua.globals().get("deferred_ran").unwrap();
        assert!(
            !ran,
            "deferred work must not cross the synchronous dispatch boundary"
        );
    }

    #[test]
    fn check_frame_uses_native_wire_admission_without_publication() {
        let (lua, ops) = setup();
        let limit = nefor_protocol::frame::MAX_LINE_BYTES;
        lua.globals().set("line_limit", limit).unwrap();
        lua.load(
            r#"
            local check = nefor.engine.check_frame
            local body = ("x"):rep(line_limit - 1)
            assert(check(body .. "\n", "mock-plugin"))
            local ok, err = check(body .. "x")
            assert(not ok and err.code == "frame_too_large")
            ok, err = check("first\nsecond")
            assert(not ok and err.code == "invalid_framing")
            assert(not pcall(check, "hello", "engine"))
        "#,
        )
        .exec()
        .unwrap();
        assert!(ops.snapshot().is_empty());
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_send_broadcast_records_call() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.send("hello")"#).exec().unwrap();
        let calls = ops.snapshot();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, SendTarget::Broadcast);
        assert_eq!(calls[0].1, "hello");
    }

    #[test]
    fn engine_send_targeted_records_call() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.send("hi", "mock-plugin")"#)
            .exec()
            .unwrap();
        let calls = ops.snapshot();
        assert_eq!(calls.len(), 1);
        let expected = PluginName::new("mock-plugin").unwrap();
        assert_eq!(calls[0].0, SendTarget::Targeted(expected));
        assert_eq!(calls[0].1, "hi");
    }

    #[test]
    fn engine_send_rejects_non_string_payload() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.send({})"#)
            .exec()
            .expect_err("table payload must be rejected");
        assert!(
            err.to_string().contains("payload must be a string"),
            "got: {err}"
        );
        assert!(ops.snapshot().is_empty());
    }

    #[test]
    fn engine_send_rejects_non_string_target() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.send("x", 42)"#)
            .exec()
            .expect_err("integer target must be rejected");
        assert!(
            err.to_string().contains("target must be a string"),
            "got: {err}"
        );
        assert!(ops.snapshot().is_empty());
    }

    #[test]
    fn engine_send_rejects_empty_payload_missing() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.send()"#)
            .exec()
            .expect_err("missing payload must be rejected");
        assert!(err.to_string().contains("payload required"), "got: {err}");
        assert!(ops.snapshot().is_empty());
    }

    #[test]
    fn engine_send_accepts_empty_string_payload() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.send("")"#).exec().unwrap();
        let calls = ops.snapshot();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, SendTarget::Broadcast);
        assert_eq!(calls[0].1, "");
    }

    #[test]
    fn engine_send_nil_target_is_broadcast() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.send("x", nil)"#).exec().unwrap();
        let calls = ops.snapshot();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, SendTarget::Broadcast);
    }

    #[test]
    fn engine_plugins_returns_empty_array_when_none() {
        let (lua, _ops) = setup();
        let n: i64 = lua
            .load(r#"return #nefor.engine.plugins()"#)
            .eval()
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn engine_plugins_returns_names_as_array() {
        let (lua, ops) = setup();
        ops.set_plugins(vec![
            PluginName::new("a").unwrap(),
            PluginName::new("b").unwrap(),
            PluginName::new("c").unwrap(),
        ]);
        let concat: String = lua
            .load(
                r#"
                local names = nefor.engine.plugins()
                table.sort(names)
                return table.concat(names, ",")
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(concat, "a,b,c");
    }

    #[test]
    fn engine_send_rejects_reserved_target_name() {
        let (lua, ops) = setup();
        // PluginName::new rejects the reserved name "engine"; the binding
        // should surface that as a Lua error rather than silently broadcasting.
        let err = lua
            .load(r#"nefor.engine.send("x", "engine")"#)
            .exec()
            .expect_err("reserved name must be rejected");
        assert!(err.to_string().contains("nefor.engine.send"), "got: {err}");
        assert!(ops.snapshot().is_empty());
    }

    #[test]
    fn engine_deliver_records_call_to_target() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.deliver("mock-plugin", "hello")"#)
            .exec()
            .unwrap();
        let delivered = ops.delivered();
        assert_eq!(delivered.len(), 1);
        let expected = PluginName::new("mock-plugin").unwrap();
        assert_eq!(delivered[0].0, expected);
        assert_eq!(delivered[0].1, "hello");
        // Critically, deliver must NOT trigger send (which logs as Step).
        assert!(
            ops.snapshot().is_empty(),
            "deliver must not invoke EngineOps::send (no LogEntry)"
        );
    }

    #[test]
    fn engine_deliver_rejects_missing_peer() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver()"#)
            .exec()
            .expect_err("missing peer must be rejected");
        assert!(err.to_string().contains("peer required"), "got: {err}");
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_deliver_rejects_missing_payload() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver("p")"#)
            .exec()
            .expect_err("missing payload must be rejected");
        assert!(err.to_string().contains("payload required"), "got: {err}");
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_deliver_rejects_non_string_peer() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver(42, "x")"#)
            .exec()
            .expect_err("integer peer must be rejected");
        assert!(
            err.to_string().contains("peer must be a string"),
            "got: {err}"
        );
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_deliver_rejects_non_string_payload() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver("p", {})"#)
            .exec()
            .expect_err("table payload must be rejected");
        assert!(
            err.to_string().contains("payload must be a string"),
            "got: {err}"
        );
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_deliver_rejects_reserved_target_name() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver("engine", "x")"#)
            .exec()
            .expect_err("reserved name must be rejected");
        assert!(
            err.to_string().contains("nefor.engine.deliver"),
            "got: {err}"
        );
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_deliver_surfaces_unknown_peer_error() {
        let (lua, ops) = setup();
        ops.set_deliver_err("target plugin 'nope' is not connected");
        let err = lua
            .load(r#"nefor.engine.deliver("nope", "x")"#)
            .exec()
            .expect_err("unknown peer must surface as Lua error");
        assert!(err.to_string().contains("not connected"), "got: {err}");
    }

    #[test]
    fn engine_deliver_batch_records_every_payload_in_order() {
        let (lua, ops) = setup();
        lua.load(r#"nefor.engine.deliver_batch("mock-plugin", { "first", "middle", "final" })"#)
            .exec()
            .unwrap();
        let delivered = ops.delivered();
        assert_eq!(delivered.len(), 3);
        assert_eq!(delivered[0].1, "first");
        assert_eq!(delivered[1].1, "middle");
        assert_eq!(delivered[2].1, "final");
    }

    #[test]
    fn engine_deliver_batch_rejects_non_string_payload() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.deliver_batch("mock-plugin", { "first", 2 })"#)
            .exec()
            .expect_err("non-string batch item must be rejected");
        assert!(err.to_string().contains("index 2"), "got: {err}");
        assert!(ops.delivered().is_empty());
    }

    #[test]
    fn engine_send_and_deliver_are_independent_paths() {
        // A `send` records a call (logs Step entry); a `deliver` records
        // a delivery (no log entry). Same VM, both surfaces, no
        // cross-contamination.
        let (lua, ops) = setup();
        lua.load(
            r#"
            nefor.engine.send("emitted", "a")
            nefor.engine.deliver("b", "delivered")
            "#,
        )
        .exec()
        .unwrap();
        assert_eq!(ops.snapshot().len(), 1, "one send recorded");
        assert_eq!(ops.delivered().len(), 1, "one delivery recorded");
        assert_eq!(ops.snapshot()[0].1, "emitted");
        assert_eq!(ops.delivered()[0].1, "delivered");
    }

    #[test]
    fn engine_shutdown_records_explicit_request() {
        let (lua, ops) = setup();
        lua.load(
            r#"nefor.engine.shutdown { code = 7, reason = "plugin exited", grace_ms = 2000 }"#,
        )
        .exec()
        .unwrap();
        assert_eq!(
            ops.shutdown_request(),
            Some((7, "plugin exited".into(), 2000))
        );
    }

    #[test]
    fn engine_shutdown_rejects_incomplete_request() {
        let (lua, ops) = setup();
        let err = lua
            .load(r#"nefor.engine.shutdown { code = 0, grace_ms = 1 }"#)
            .exec()
            .expect_err("reason is required");
        assert!(err.to_string().contains("reason"));
        assert_eq!(ops.shutdown_request(), None);
    }
}
