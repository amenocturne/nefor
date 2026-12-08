//! Private Lua executor slice. Only an explicit child entry supplies the
//! broker's owned stdio halves and the Lua source. No installed launch route.

use std::{
    collections::VecDeque,
    num::NonZeroU64,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use mlua::{Function, Lua, LuaSerdeExt, RegistryKey, Table};
use serde_json::{Map, Value};
use tokio::{
    sync::{mpsc, oneshot},
    time::{timeout_at, Instant},
};

use crate::{
    events::{EventBus, EventName, EventPayload, SHUTDOWN},
    paths::DataDir,
};

use super::{
    bindings::{
        bus::{dispatch_subscriptions, install_bus_with_attachment, EventSubscriptions},
        engine::{
            install_check_frame, install_check_ncp_envelope, install_defer, install_delivery,
            install_plugin_list, install_seed, install_send, install_shutdown,
        },
        plugins::install_boot_plugins,
        process::{self, RuntimeProcessRegistry},
        CooperativeTasks, SendTarget,
    },
    log::log_entry_to_lua_table,
    vm::{
        config_dispatch, install_nefor_surface, install_runtime_options, load_init_chunk,
        run_one_cooperative_task,
    },
};

use nefor_protocol::{
    event_log::LogEntry,
    executor_append::{encode_request, AppendOperation, AppendOutcome, RawAppend},
    executor_boot::{
        LogTailAdmission, LogTailRequest, RegisterOutcome, RegisterRequest, SeedOutcome,
        SeedRequest, SEED_UNAVAILABLE,
    },
    executor_classifier::{Outcome as ClassifierOutcome, MAX_INPUT},
    executor_delivery::{
        ActionDrainFrame, ActionSettlement, DeliveryAdmission, DeliveryOutcome, DirectedDelivery,
        DrainSubject, Forward,
    },
    executor_replay::{LogFrame, PeerInput, ReplayCursor},
    executor_shutdown::{SessionEndSynced, ShutdownAdmission, ShutdownFinished},
    frame::admit_frame,
};

use crate::executor_stdio::{
    AppendClient, BootReply, BootRequest, Deliveries, ExecutorStdio, StdioEnd,
};
use nefor_protocol::frame::{BoxedReader, BoxedWriter};

#[derive(Debug)]
pub enum LuaExecutorEnd {
    ShutdownFinished,
    ShutdownFinishDeadline,
    CallbackStopped,
    Transport(StdioEnd),
    /// A native Lua binding need not be interruptible. The explicit child
    /// entry must exit in this case; do not reuse the process or claim a join.
    OwnerUnresponsive(StdioEnd),
    /// Lua stopped, but not every registered native child was confirmed reaped.
    ProcessCleanupIncomplete {
        transport: Option<StdioEnd>,
        reason: ProcessCleanupFailure,
    },
}

#[derive(Debug)]
pub enum ProcessCleanupFailure {
    Deadline,
    WaitUnconfirmed,
}

pub struct ExecutorConfig {
    pub data_dir: DataDir,
    pub engine_executable: PathBuf,
    pub shutdown_grace: Duration,
}

/// One-shot child entry. Boot evaluates the chunk synchronously and obtains
/// its callback before delivering any frames. Only the owner calls Lua, once
/// per validated log frame; the callback returns true to stop. Appends open
/// at snapshot-end, not at boot, and the pipe driver never enters Lua.
///
/// On transport loss a pending append can unwind with its outcome, but no
/// more queued frames are admitted. The grace period bounds waiting for the
/// owner and its registered native children, not native execution. The caller
/// must own executor exit/reap (also on cancellation); this function reports
/// neither the executor's OS wait nor broker drain.
pub async fn run(
    reader: BoxedReader,
    writer: BoxedWriter,
    name: &str,
    source: &str,
    config: ExecutorConfig,
) -> mlua::Result<LuaExecutorEnd> {
    run_source(
        reader,
        writer,
        Source::Callback {
            name: name.into(),
            source: source.into(),
        },
        config,
    )
    .await
}

/// Private serve-mode entry for a real configuration file. The child entry
/// owns argv, cwd and stdio setup; config-relative paths resolve in the child.
/// The parent broker owns the startup deadline and the OS wait observation.
/// The entry must reserve the passed pipe halves for NCP and separate them
/// from the process's ordinary stdin/stdout before starting the VM.
pub async fn run_config(
    reader: BoxedReader,
    writer: BoxedWriter,
    init: PathBuf,
    runtime_argv: Vec<String>,
    config: ExecutorConfig,
) -> mlua::Result<LuaExecutorEnd> {
    run_config_with_lua(reader, writer, init, runtime_argv, config, Lua::new, false).await
}

pub(super) async fn run_config_with_lua(
    reader: BoxedReader,
    writer: BoxedWriter,
    init: PathBuf,
    runtime_argv: Vec<String>,
    config: ExecutorConfig,
    new_lua: fn() -> Lua,
    private_sessions_role: bool,
) -> mlua::Result<LuaExecutorEnd> {
    run_source(
        reader,
        writer,
        Source::Config {
            init,
            runtime_argv,
            new_lua,
            private_sessions_role,
        },
        config,
    )
    .await
}

enum Source {
    Callback {
        name: String,
        source: String,
    },
    Config {
        init: PathBuf,
        runtime_argv: Vec<String>,
        new_lua: fn() -> Lua,
        private_sessions_role: bool,
    },
}

async fn run_source(
    reader: BoxedReader,
    writer: BoxedWriter,
    source: Source,
    config: ExecutorConfig,
) -> mlua::Result<LuaExecutorEnd> {
    let (driver, append, mut deliveries) = ExecutorStdio::new(reader, writer);
    let (done_tx, mut done_rx) = oneshot::channel();
    let (boot_owner, boot_driver) = if matches!(source, Source::Config { .. }) {
        let (ready, ready_rx) = oneshot::channel();
        let (seed, seeds) = mpsc::channel(1);
        (Some((ready, seed)), Some((ready_rx, seeds)))
    } else {
        (None, None)
    };
    let (finish_tx, finish_rx) = oneshot::channel();
    let drive = async {
        match boot_driver {
            Some((ready, seeds)) => driver.run_config(ready, seeds, finish_rx).await,
            None => driver.run().await,
        }
    };
    let shutdown_grace = config.shutdown_grace;
    let runtime = tokio::runtime::Handle::current();
    let owner = thread::Builder::new()
        .name("lua-executor".into())
        .spawn(move || {
            // Enter for the same process binding's spawn and IO registration.
            // Lua still runs on this thread, outside an async task.
            let _entered = runtime.enter();
            let processes = Arc::default();
            let result = run_owner(
                source,
                config,
                append,
                &mut deliveries,
                boot_owner,
                &processes,
            );
            // Keep the receiver alive until the supervisor sees owner completion;
            // normal callback stop is not a DeliveryClosed transport failure.
            if let Err((_, _, processes)) = done_tx.send((result, deliveries, processes)) {
                // The caller stopped waiting. Retain the existing best-effort
                // stop request if the owner later manages to return.
                process::terminate_runtime_processes(&processes);
            }
        })
        .map_err(mlua::Error::external)?;

    tokio::pin!(drive);
    let (done, end, deadline) = tokio::select! {
        biased;
        end = &mut drive => {
            let deadline = Instant::now() + shutdown_grace;
            match timeout_at(deadline, &mut done_rx).await {
                Ok(done) => (done, Some(end), deadline),
                Err(_) => return Ok(LuaExecutorEnd::OwnerUnresponsive(end)),
            }
        },
        done = &mut done_rx => (done, None, Instant::now() + shutdown_grace),
    };
    owner
        .join()
        .map_err(|_| mlua::Error::runtime("Lua executor owner panicked"))?;
    let (result, _deliveries, processes) = done.map_err(mlua::Error::external)?;
    let cleanup = timeout_at(deadline, process::shutdown_runtime_processes(&processes));
    tokio::pin!(cleanup);
    let (cleanup, end) = if end.is_some() || !matches!(result, Ok(Some(_))) {
        (cleanup.await, end)
    } else {
        tokio::select! {
            biased;
            end = &mut drive => (cleanup.await, Some(end)),
            cleanup = &mut cleanup => (cleanup, None),
        }
    };
    let failure = match cleanup {
        Ok(true) => None,
        Ok(false) => Some(ProcessCleanupFailure::WaitUnconfirmed),
        Err(_) => Some(ProcessCleanupFailure::Deadline),
    };
    if let Some(reason) = failure {
        tracing::warn!(?reason, transport = ?end, "Lua executor native child cleanup incomplete");
        result?;
        return Ok(LuaExecutorEnd::ProcessCleanupIncomplete {
            transport: end,
            reason,
        });
    }
    let shutdown = result?;
    if let Some(request_id) = shutdown.filter(|_| end.is_none()) {
        if finish_tx.send(request_id).is_ok() {
            return Ok(match timeout_at(deadline, &mut drive).await {
                Ok(StdioEnd::ShutdownFinished) => LuaExecutorEnd::ShutdownFinished,
                Ok(end) => LuaExecutorEnd::Transport(end),
                Err(_) => LuaExecutorEnd::ShutdownFinishDeadline,
            });
        }
        return Ok(LuaExecutorEnd::ShutdownFinishDeadline);
    }
    Ok(end.map_or(LuaExecutorEnd::CallbackStopped, LuaExecutorEnd::Transport))
}

fn submit_boot(
    requests: &mpsc::Sender<BootRequest>,
    next: &AtomicU64,
    operation: &str,
    reply: BootReply,
    encode: impl FnOnce(NonZeroU64) -> Result<String, nefor_protocol::frame::AdmissionError>,
) -> mlua::Result<()> {
    let id = next
        .load(Ordering::Relaxed)
        .checked_add(1)
        .and_then(NonZeroU64::new)
        .ok_or_else(|| {
            mlua::Error::runtime(format!("{operation} not submitted: request IDs exhausted"))
        })?;
    let line = encode(id)
        .map_err(|error| mlua::Error::runtime(format!("{operation} not submitted: {error}")))?;
    requests
        .try_send(BootRequest { id, line, reply })
        .map_err(|_| {
            mlua::Error::runtime(format!(
                "{operation} not submitted: config boot is not open"
            ))
        })?;
    next.store(id.get(), Ordering::Relaxed);
    Ok(())
}

fn run_owner(
    source: Source,
    config: ExecutorConfig,
    append: AppendClient,
    deliveries: &mut Deliveries,
    boot: Option<(oneshot::Sender<()>, mpsc::Sender<BootRequest>)>,
    processes: &RuntimeProcessRegistry,
) -> mlua::Result<Option<ShutdownFinished>> {
    let lua = match &source {
        Source::Callback { .. } => Lua::new(),
        Source::Config { new_lua, .. } => new_lua(),
    };
    let events = Arc::new(EventBus::new());
    let nefor = install_nefor_surface(
        &lua,
        config.data_dir,
        move || config.engine_executable.canonicalize(),
        Arc::clone(&events),
    )?;
    lua.set_app_data(ReplayCursor::default());
    lua.set_app_data(OwnAppendFrontier::default());
    lua.set_app_data(VoluntaryShutdown::default());
    let engine = nefor.get::<Table>("engine")?;
    let subscriptions = Arc::new(Mutex::new(EventSubscriptions::new()));
    let tasks = Arc::new(Mutex::new(VecDeque::new()));
    let (callback_tx, mut callbacks) = mpsc::unbounded_channel();
    let (classification_tx, mut classifications) = mpsc::unbounded_channel();
    if matches!(&source, Source::Config { .. }) {
        install_defer(&lua, &engine, Arc::clone(&tasks))?;
    }
    let append = Arc::new(append);
    let mut boot_append = None;
    let ready = if let Some((ready, boot_requests)) = boot {
        let next = Arc::new(AtomicU64::new(0));
        boot_append = Some((boot_requests.clone(), Arc::clone(&next)));
        let seed_next = Arc::clone(&next);
        let seed = boot_requests.clone();
        install_seed(&lua, &engine, move |rows| {
            let through = rows.len();
            let (reply, result) = oneshot::channel();
            submit_boot(
                &seed,
                &seed_next,
                "seed",
                BootReply::Seed { through, reply },
                |request_id| Ok(SeedRequest { request_id, rows }.encode()),
            )?;
            match result.blocking_recv() {
                Ok(SeedOutcome::Seeded { .. }) => Ok(()),
                Ok(SeedOutcome::Unavailable) => Err(mlua::Error::runtime(SEED_UNAVAILABLE)),
                Err(_) => Err(mlua::Error::runtime(
                    "seed outcome unknown: no matching boot receipt",
                )),
            }
        })?;
        let tail = boot_requests.clone();
        let tail_next = Arc::clone(&next);
        let live_tail = Arc::clone(&append);
        install_bus_with_attachment(&lua, &nefor, Arc::clone(&subscriptions), move |lua| {
            match lua.app_data_ref::<SubscriptionPhase>().as_deref() {
                // A fold started late catches up from the local mirror
                // like an ordinary subscriber (principle 21); both attach
                // at the broker's live tail.
                Some(SubscriptionPhase::Live) => {
                    let message = match live_tail.log_tail_blocking(None) {
                        Ok(Ok(LogTailAdmission::Attached { through })) => return Ok(through),
                        Ok(Ok(LogTailAdmission::ReplayIncomplete)) => {
                            "log-tail attachment refused: replay incomplete".into()
                        }
                        Ok(Ok(LogTailAdmission::InvalidRequest)) => {
                            "log-tail attachment refused: invalid request".into()
                        }
                        Ok(Err(reason)) => {
                            format!("log-tail attachment outcome unknown: {}", reason.as_str())
                        }
                        Err(error) => format!("log-tail attachment not submitted: {error}"),
                    };
                    return Err(mlua::Error::runtime(message));
                }
                // Registered while the boot snapshot is delivered: every row
                // of the snapshot precedes it, and it catches up like above.
                Some(SubscriptionPhase::SnapshotEnd(through)) => return Ok(*through),
                Some(SubscriptionPhase::Snapshot) => {
                    return Err(mlua::Error::runtime(
                        "log-tail attachment not submitted: snapshot delivery incomplete",
                    ))
                }
                None => {} // init.lua, before boot-ready
            }
            let (reply, result) = oneshot::channel();
            submit_boot(
                &tail,
                &tail_next,
                "log-tail attachment",
                BootReply::LogTail(reply),
                |id| Ok(LogTailRequest { request_id: id }.encode()),
            )?;
            result.blocking_recv().map_err(|_| {
                mlua::Error::runtime(
                    "log-tail attachment outcome unknown: no matching boot receipt",
                )
            })
        })?;
        install_boot_plugins(&lua, &nefor, move |name, command, terminal| {
            let (reply, result) = oneshot::channel();
            submit_boot(
                &boot_requests,
                &next,
                "registration",
                BootReply::Register(reply),
                |id| {
                    Ok(RegisterRequest {
                        request_id: id,
                        name: name.as_str().into(),
                        command,
                        foreground: terminal == nefor_protocol::spawn::TerminalMode::Foreground,
                    }
                    .encode())
                },
            )?;
            match result.blocking_recv() {
                Ok(RegisterOutcome::Registered) => Ok(()),
                Ok(RegisterOutcome::Refused { reason }) => Err(mlua::Error::runtime(reason)),
                Err(_) => Err(mlua::Error::runtime(
                    "registration outcome unknown: no matching boot receipt",
                )),
            }
        })?;
        Some(ready)
    } else {
        None
    };
    if matches!(&source, Source::Config { .. }) {
        let boot = boot_append.clone();
        let live = Arc::clone(&append);
        process::install_process_with_admission(
            &lua,
            &nefor,
            callback_tx,
            Arc::clone(processes),
            move |lua| {
                let acknowledged = if log_is_live(lua) {
                    live.local_spawn_blocking(None)
                } else if let Some((requests, next)) = boot
                    .as_ref()
                    .filter(|_| lua.app_data_ref::<SubscriptionPhase>().is_none())
                {
                    let (reply, result) = oneshot::channel();
                    submit_boot(
                        requests,
                        next,
                        "local spawn",
                        BootReply::LocalSpawn(reply),
                        |id| Ok(nefor_protocol::executor_boot::encode_local_spawn(id)),
                    )?;
                    result.blocking_recv().is_ok()
                } else {
                    false
                };
                if acknowledged {
                    Ok(())
                } else {
                    Err(mlua::Error::runtime(
                        "nefor.process.spawn: no broker ownership acknowledgement",
                    ))
                }
            },
        )?;
    }
    install_check_frame(&lua, &engine)?;
    install_check_ncp_envelope(&lua, &engine)?;
    let raw = Arc::clone(&append);
    install_send(&lua, &engine, move |lua, target, payload| {
        // Preflight native limits before JSON encoding; the broker still
        // validates and commits at the same point as embedded send.
        let payload = match admit_frame(payload) {
            Ok(payload) => payload,
            Err(error) => return Ok(Err(error)),
        };
        let target = match target {
            SendTarget::Broadcast => None,
            SendTarget::Targeted(name) => Some(name.as_str().to_owned()),
        };
        let outcome = if log_is_live(lua) {
            raw.raw_append_blocking(payload, target, None)
        } else if let Some((requests, next)) = boot_append
            .as_ref()
            .filter(|_| lua.app_data_ref::<SubscriptionPhase>().is_none())
        {
            let (reply, result) = oneshot::channel();
            submit_boot(
                requests,
                next,
                "append",
                BootReply::RawAppend(reply),
                |id| {
                    encode_request(
                        id.get(),
                        AppendOperation::Raw(RawAppend { payload, target }),
                    )
                },
            )?;
            Ok(result.blocking_recv().map_err(|_| {
                mlua::Error::runtime("append admission unknown: no matching boot receipt")
            })?)
        } else {
            return Err(mlua::Error::runtime(
                "append not submitted: ordered log is not live",
            ));
        };
        match outcome {
            Ok(AppendOutcome::Appended(position)) => record_append(lua, position).map(Ok),
            Ok(AppendOutcome::RawRejected(error)) => Ok(Err(error)),
            Ok(
                AppendOutcome::ActionRecorded(_)
                | AppendOutcome::DrainReceiptConsumed
                | AppendOutcome::Forwarded,
            ) => Err(mlua::Error::runtime("unexpected action receipt")),
            Ok(AppendOutcome::Unknown(reason)) => Err(mlua::Error::runtime(format!(
                "append admission unknown: {}",
                reason.as_str()
            ))),
            Ok(AppendOutcome::Rejected(reason)) => {
                Err(mlua::Error::runtime(format!("append rejected: {reason}")))
            }
            Err(error) => Err(mlua::Error::runtime(format!(
                "append not submitted: {error}"
            ))),
        }
    })?;
    let private_sessions_role = matches!(
        source,
        Source::Config {
            private_sessions_role: true,
            ..
        }
    );
    let action_terminals = lua.create_table()?;
    let action_recorder = lua.create_table()?;
    if ready.is_some() {
        let register = action_terminals.clone();
        engine.set(
            "on_action_drain_terminal",
            lua.create_function(move |_, (actor, handler): (String, Function)| {
                if register.contains_key(actor.as_str())? {
                    return Err(mlua::Error::runtime(
                        "action drain handler already registered",
                    ));
                }
                register.raw_set(actor, handler)
            })?,
        )?;
        let recorder = action_recorder.clone();
        engine.set(
            "on_recorded_action_drain",
            lua.create_function(move |_, callback: Function| {
                if recorder.contains_key(1)? {
                    return Err(mlua::Error::runtime(
                        "action drain recorder already registered",
                    ));
                }
                recorder.raw_set(1, callback)
            })?,
        )?;
        if private_sessions_role {
            install_sync_process_refusal(&lua, &engine)?;
            install_classifier(&lua, &engine, Arc::clone(&append), classification_tx)?;
            let recorder = action_recorder.clone();
            engine.set(
                "on_private_session_finalize",
                lua.create_function(move |lua, callback: Function| {
                    if log_is_live(lua) || recorder.contains_key(1)? {
                        return Err(mlua::Error::runtime(
                            "Sessions owner must consent once during config boot",
                        ));
                    }
                    recorder.raw_set(1, callback)?;
                    recorder.raw_set(2, true)
                })?,
            )?;
        }
        let consent = action_recorder.clone();
        let shutdown = Arc::clone(&append);
        install_shutdown(&lua, &engine, move |lua, code, reason, grace_ms| {
            if !log_is_live(lua) {
                return Err(mlua::Error::runtime(
                    "shutdown not submitted: ordered log is not live",
                ));
            }
            // Success acknowledges the request only, not process exit or drain.
            let started = Instant::now();
            // A local upper bound must not grant more time than the broker
            // acceptance-based grace. The broker still checks its own deadline.
            let drain_deadline = started.checked_add(Duration::from_millis(grace_ms));
            let message = match shutdown.shutdown_blocking(
                code,
                reason,
                grace_ms,
                drain_finalization_selected(&consent)?,
                None,
            ) {
                Ok(Ok((request_id, ShutdownAdmission::Accepted))) => {
                    lua.set_app_data(VoluntaryShutdown::Finish(request_id));
                    return Ok(());
                }
                Ok(Ok((request_id, ShutdownAdmission::AcceptedDrainingActions))) => {
                    let deadline = drain_deadline
                        .ok_or_else(|| mlua::Error::runtime("invalid action drain deadline"))?;
                    lua.set_app_data(VoluntaryShutdown::WaitingForActions(request_id, deadline));
                    return Ok(());
                }
                Ok(Ok((_, ShutdownAdmission::InvalidRequest))) => {
                    "shutdown not admitted: invalid request".into()
                }
                Ok(Ok((_, ShutdownAdmission::ReplayIncomplete))) => {
                    "shutdown not admitted: replay incomplete".into()
                }
                Ok(Ok((_, ShutdownAdmission::Unavailable))) => {
                    "shutdown not admitted: lifecycle unavailable".into()
                }
                Ok(Err(reason)) => format!("shutdown admission unknown: {}", reason.as_str()),
                Err(error) => format!("shutdown not submitted: {error}"),
            };
            Err(mlua::Error::runtime(message))
        })?;
        let membership = Arc::clone(&append);
        install_plugin_list(&lua, &engine, move |lua| {
            if !log_is_live(lua) {
                // The boot exchange runs before participating transports attach.
                return Ok(Vec::new());
            }
            membership
                .plugins_blocking(None)
                .map_err(|error| {
                    mlua::Error::runtime(format!("plugin list not submitted: {error}"))
                })?
                .map_err(|reason| {
                    mlua::Error::runtime(format!(
                        "plugin list outcome unknown: {}",
                        reason.as_str()
                    ))
                })
        })?;
        let client = Arc::clone(&append);
        let submit =
            move |lua: &Lua, target: nefor_protocol::PluginName, mut delivery: DirectedDelivery| {
                if !log_is_live(lua) {
                    return Err(mlua::Error::runtime(
                        "delivery not submitted: ordered log is not live",
                    ));
                }
                delivery.normalize().map_err(mlua::Error::external)?;
                match client.deliver_blocking(target.to_string(), delivery, None) {
                    Ok(DeliveryOutcome::Admission(DeliveryAdmission::Delivered)) => Ok(()),
                    Ok(DeliveryOutcome::Admission(DeliveryAdmission::NotAdmitted { error })) => {
                        Err(mlua::Error::external(error))
                    }
                    Ok(DeliveryOutcome::Admission(DeliveryAdmission::InvalidRequest)) => Err(
                        mlua::Error::runtime("delivery not admitted: invalid request"),
                    ),
                    Ok(DeliveryOutcome::Admission(DeliveryAdmission::ReplayIncomplete)) => Err(
                        mlua::Error::runtime("delivery not admitted: replay incomplete"),
                    ),
                    Ok(DeliveryOutcome::Unknown(reason)) => Err(mlua::Error::runtime(format!(
                        "delivery admission unknown: {}",
                        reason.as_str()
                    ))),
                    Err(error) => Err(mlua::Error::runtime(format!(
                        "delivery not submitted: {error}"
                    ))),
                }
            };
        let action = submit.clone();
        engine.set(
            "deliver_action",
            lua.create_function(
                move |lua, (target, scope, payload): (String, mlua::Value, String)| {
                    let target =
                        nefor_protocol::PluginName::new(target).map_err(mlua::Error::external)?;
                    let settlement = lua.from_value(scope)?;
                    action(
                        lua,
                        target,
                        DirectedDelivery::Registered {
                            settlement,
                            payload,
                        },
                    )
                },
            )?,
        )?;
        let watch = submit.clone();
        engine.set(
            "watch_reply",
            lua.create_function(move |lua, (target, scope): (String, mlua::Value)| {
                let target =
                    nefor_protocol::PluginName::new(target).map_err(mlua::Error::external)?;
                watch(
                    lua,
                    target,
                    DirectedDelivery::Watch {
                        settlement: lua.from_value(scope)?,
                    },
                )
            })?,
        )?;
        let retire = submit.clone();
        engine.set(
            "retire_action",
            lua.create_function(move |lua, (target, id): (String, mlua::Value)| {
                let target =
                    nefor_protocol::PluginName::new(target).map_err(mlua::Error::external)?;
                retire(
                    lua,
                    target,
                    DirectedDelivery::Retire {
                        id: lua.from_value(id)?,
                    },
                )
            })?,
        )?;
        let single = submit.clone();
        install_delivery(
            &lua,
            &engine,
            move |lua, target, payload| single(lua, target, DirectedDelivery::Single { payload }),
            move |lua, target, payloads| submit(lua, target, DirectedDelivery::Batch { payloads }),
        )?;
    }
    let executor = lua.create_table()?;
    let ordinary_append = Arc::clone(&append);
    executor.set(
        "append",
        lua.create_function(move |lua, event: Table| {
            if !log_is_live(lua) {
                return Ok((
                    None,
                    Some("not_submitted"),
                    Some("ordered log is not live".into()),
                ));
            }
            let event = lua.from_value::<Map<String, Value>>(mlua::Value::Table(event))?;
            match ordinary_append.append_blocking(event, None) {
                Ok(AppendOutcome::Appended(position)) => {
                    record_append(lua, position)?;
                    Ok((Some(position.get()), None, None))
                }
                Ok(AppendOutcome::Rejected(reason)) => Ok((None, Some("rejected"), Some(reason))),
                Ok(AppendOutcome::Unknown(reason)) => {
                    Ok((None, Some("unknown"), Some(reason.as_str().into())))
                }
                Ok(
                    AppendOutcome::ActionRecorded(_)
                    | AppendOutcome::DrainReceiptConsumed
                    | AppendOutcome::Forwarded,
                ) => Err(mlua::Error::runtime("unexpected action receipt")),
                Ok(AppendOutcome::RawRejected(error)) => {
                    Ok((None, Some("rejected"), Some(error.to_string())))
                }
                Err(error) => Ok((None, Some("not_submitted"), Some(error.to_string()))),
            }
        })?,
    )?;
    nefor.set("executor", executor)?;
    lua.globals().set("nefor", nefor.clone())?;

    let (callback, ingress) = match source {
        Source::Callback { name, source } => (
            Dispatch::Frame(lua.load(source).set_name(name).eval()?),
            None,
        ),
        Source::Config {
            init, runtime_argv, ..
        } => {
            install_runtime_options(&lua, &nefor, &runtime_argv)?;
            load_init_chunk(&lua, &init).map_err(mlua::Error::external)?;
            let callback = config_dispatch(&lua).map_err(mlua::Error::external)?;
            let globals = lua.globals();
            let ingress = PluginHooks {
                batch: globals.get::<Function>("invoke_from_plugin_batch").ok(),
                single: globals.get::<Function>("invoke_from_plugin").ok(),
            };
            (
                Dispatch::Log {
                    callback,
                    log: lua.create_table()?,
                },
                Some(ingress),
            )
        }
    };
    if let Some(ready) = ready {
        lua.set_app_data(SubscriptionPhase::Snapshot);
        if ready.send(()).is_err() {
            return Ok(None);
        }
    }
    // Late ordinary subscribers catch up from the validated stream, not the
    // mutable dispatch table. This mirror is local to this Lua owner; it never
    // admits rows or determines attachment positions.
    let mut rows = Vec::<LogEntry>::new();
    let mut drain_prefix: Option<DrainPrefix> = None;
    let mut waiting: Option<(OwnerInput, usize)> = None;
    loop {
        let catch_up = log_is_live(&lua)
            && subscriptions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .next_entry()
                .is_some_and(|next| next < rows.len());
        if catch_up {
            dispatch_subscriptions(&lua, &subscriptions, rows.len(), |range| {
                (&rows[range]).into()
            });
        }
        let shutdown = VoluntaryShutdown::current(&lua);
        // A receipt asserts admission, not that dispatch and the subscribers
        // folded the row. Like the embedded host, fold our own append cascade
        // before another deferred turn. Never pump Lua inside a send binding.
        let (shutdown, ran_task) = if matches!(shutdown, VoluntaryShutdown::Idle)
            && log_is_live(&lua)
            && !fold_pending(&lua, &callback, rows.len())
        {
            run_deferred_turn(&lua, &tasks)?
        } else {
            (shutdown, false)
        };
        if let VoluntaryShutdown::Finish(request_id) = shutdown {
            if !fold_pending(&lua, &callback, rows.len()) && !deliveries.is_closed() {
                events.emit(&EventName::from(SHUTDOWN), EventPayload::None);
                return Ok(Some(ShutdownFinished {
                    request_id,
                    session_end_synced: None,
                    no_session_journal_after: None,
                }));
            }
        }
        let live_and_idle = matches!(shutdown, VoluntaryShutdown::Idle) && log_is_live(&lua);
        let callbacks_ready = live_and_idle && !fold_pending(&lua, &callback, rows.len());
        // Fairness rule for native callbacks and classifications. Handlers
        // that append while folding their own rows can keep an own-append
        // fold pending at every turn, so "no fold pending" alone starves
        // timers. A callback noticed while a fold is pending is held with the
        // own-append frontier of that moment. It runs once every row up to
        // that frontier is folded, before any further wire input, even if
        // handlers have appended more since. It still runs only with a live
        // log, outside shutdown, and between turns, never inside a fold.
        if live_and_idle && waiting.is_none() && !callbacks_ready {
            let frontier = lua.app_data_ref::<OwnAppendFrontier>().map_or(0, |f| f.0);
            if let Ok(first) = callbacks.try_recv() {
                waiting = Some((OwnerInput::Native(first), frontier));
            } else if let Ok(classification) = classifications.try_recv() {
                waiting = Some((OwnerInput::Classification(classification), frontier));
            }
        }
        if live_and_idle
            && waiting
                .as_ref()
                .is_some_and(|(_, mark)| rows.len() >= *mark)
        {
            match waiting.take().map(|(input, _)| input) {
                Some(OwnerInput::Native(first)) => {
                    process::invoke_callback_turn(&lua, &mut callbacks, first);
                }
                Some(OwnerInput::Classification(classification)) => classification.invoke(&lua),
                _ => {}
            }
            continue;
        }
        // Wait for either source without entering Lua from the pipe driver or
        // a native process task. During replay, native callbacks stay queued.
        let input = tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                wire = deliveries.recv() => wire.map(OwnerInput::Wire),
                Some(classification) = classifications.recv(), if callbacks_ready => Some(OwnerInput::Classification(classification)),
                Some(callback) = callbacks.recv(), if callbacks_ready => Some(OwnerInput::Native(callback)),
                () = std::future::ready(()), if callbacks_ready && (ran_task || catch_up) => Some(OwnerInput::Continue),
            }
        });
        let wire = match input {
            Some(OwnerInput::Wire(wire)) => wire,
            Some(OwnerInput::Native(first)) => {
                process::invoke_callback_turn(&lua, &mut callbacks, first);
                continue;
            }
            Some(OwnerInput::Classification(classification)) => {
                classification.invoke(&lua);
                continue;
            }
            Some(OwnerInput::Continue) => continue,
            None => break,
        };
        if let Some(frame) = ActionDrainFrame::decode(&wire) {
            let VoluntaryShutdown::WaitingForActions(expected, deadline) = shutdown else {
                return Err(mlua::Error::runtime(
                    "action drain frame outside voluntary drain",
                ));
            };
            if !matches!(&frame, ActionDrainFrame::End { .. }) {
                if Instant::now() >= deadline {
                    return Err(mlua::Error::runtime("drain settlement deadline elapsed"));
                }
                if drain_prefix.is_none() {
                    let bind = action_recorder.raw_get::<Option<Function>>(1)?;
                    let (recorder, finalize) = match bind {
                        Some(bind) => bind
                            .call::<(Function, Option<Function>)>(rows.len())
                            .map(|(r, f)| (Some(r), f))?,
                        None => (None, None),
                    };
                    drain_prefix = Some(DrainPrefix {
                        consumed_through: rows.len(),
                        recorder,
                        finalize,
                    });
                }
            }
            match frame {
                ActionDrainFrame::Captured {
                    owner,
                    id,
                    peer,
                    line,
                } => {
                    if Instant::now() >= deadline {
                        return Err(mlua::Error::runtime("action settlement deadline elapsed"));
                    }
                    let Some(DrainPrefix {
                        consumed_through,
                        recorder,
                        ..
                    }) = drain_prefix.as_mut()
                    else {
                        return Err(mlua::Error::runtime("missing action drain prefix"));
                    };
                    // The owner interprets the verbatim reply. A receipt callback
                    // records it, as the owner's own row when one is returned.
                    let handler = action_terminals.raw_get::<Function>(owner.as_str())?;
                    // A third result forwards a payload to a watch instead of recording.
                    let (receipt, row, forward) =
                        handler.call::<(Option<Function>, Option<String>, mlua::Value)>((
                            lua.to_value(&id)?,
                            peer.as_str(),
                            line,
                        ))?;
                    let forward: Option<Forward> = lua.from_value(forward)?;
                    if let Some(forward) = forward {
                        let decision = ActionSettlement {
                            shutdown_id: expected,
                            subject: DrainSubject::Settlement(id),
                            record: false,
                            row: None,
                            forward: Some(forward),
                        };
                        match append.settle_action_blocking(decision, Some(deadline)) {
                            Ok(AppendOutcome::Forwarded) => continue,
                            _ => return Err(mlua::Error::runtime("drain forward not confirmed")),
                        }
                    }
                    let decision = ActionSettlement {
                        shutdown_id: expected,
                        subject: DrainSubject::Settlement(id),
                        record: receipt.is_some(),
                        row: receipt.is_some().then_some(row).flatten(),
                        forward: None,
                    };
                    let settled = append.settle_action_blocking(decision, Some(deadline));
                    match (receipt, settled) {
                        (Some(receipt), Ok(AppendOutcome::ActionRecorded(range))) => {
                            persist_drain_range(
                                &lua,
                                consumed_through,
                                recorder.as_ref(),
                                &range,
                                deadline,
                            )?;
                            receipt.call::<()>(range.through.get())?;
                            if drain_finalization_selected(&action_recorder)? {
                                confirm_drain_receipt(&append, expected, range.through, deadline)?;
                            }
                        }
                        (None, Ok(AppendOutcome::Rejected(reason))) if reason == "declined" => {}
                        (_, Ok(AppendOutcome::Rejected(reason))) => {
                            return Err(mlua::Error::runtime(format!(
                                "action settlement rejected: {reason}"
                            )))
                        }
                        _ => return Err(mlua::Error::runtime("action settlement not confirmed")),
                    }
                }
                ActionDrainFrame::FinalizeSession {
                    request_id,
                    through,
                    after,
                } => {
                    let Some(DrainPrefix {
                        mut consumed_through,
                        finalize: Some(finalize),
                        ..
                    }) = drain_prefix.take()
                    else {
                        return Err(mlua::Error::runtime("missing consenting Sessions writer"));
                    };
                    if !private_sessions_role
                        || request_id != expected
                        || consumed_through != after
                        || fold_pending(&lua, &callback, rows.len())
                        || !lua
                            .app_data_ref::<ReplayCursor>()
                            .is_some_and(|cursor| cursor.at_live_tail(through))
                        || Instant::now() >= deadline
                    {
                        return Err(mlua::Error::runtime(
                            "Sessions finalization outside the shutdown log prefix",
                        ));
                    }
                    let (row, sync): (mlua::Value, Option<Function>) = finalize.call(())?;
                    if row == mlua::Value::Boolean(false) && sync.is_none() {
                        if Instant::now() >= deadline {
                            return Err(mlua::Error::runtime(
                                "Sessions finalization deadline elapsed",
                            ));
                        }
                        return Ok(Some(ShutdownFinished {
                            request_id,
                            session_end_synced: None,
                            no_session_journal_after: Some(after),
                        }));
                    }
                    let sync =
                        sync.ok_or_else(|| mlua::Error::runtime("missing Sessions sync callback"))?;
                    let row: String = lua.from_value(row)?;
                    let decision = ActionSettlement {
                        shutdown_id: request_id,
                        subject: DrainSubject::SessionEnd { after },
                        record: true,
                        row: Some(row.clone()),
                        forward: None,
                    };
                    let Ok(AppendOutcome::ActionRecorded(range)) =
                        append.settle_action_blocking(decision, Some(deadline))
                    else {
                        return Err(mlua::Error::runtime("session_end append not confirmed"));
                    };
                    // The engine appends the row verbatim; anything else is not ours.
                    if !range.rows.last().is_some_and(|stored| {
                        !stored.entry.historical
                            && stored.entry.target.is_none()
                            && stored.entry.payload == row
                    }) {
                        return Err(mlua::Error::runtime(
                            "session_end receipt does not match the authored row",
                        ));
                    }
                    persist_drain_range(
                        &lua,
                        &mut consumed_through,
                        Some(&sync),
                        &range,
                        deadline,
                    )?;
                    return Ok(Some(ShutdownFinished {
                        request_id,
                        no_session_journal_after: None,
                        session_end_synced: Some(SessionEndSynced {
                            position: range.through,
                        }),
                    }));
                }
                ActionDrainFrame::End {
                    request_id,
                    through,
                } => {
                    if drain_finalization_selected(&action_recorder)?
                        || request_id != expected
                        || !lua
                            .app_data_ref::<ReplayCursor>()
                            .is_some_and(|cursor| cursor.at_live_tail(through))
                    {
                        return Err(mlua::Error::runtime(
                            "action drain ended outside the shutdown log prefix",
                        ));
                    }
                    lua.set_app_data(VoluntaryShutdown::Finish(request_id));
                }
            }
            continue;
        }
        if let Some((hooks, input)) = ingress
            .as_ref()
            .and_then(|hooks| PeerInput::decode(&wire).map(|input| (hooks, input)))
        {
            if !lua
                .app_data_ref::<ReplayCursor>()
                .is_some_and(|cursor| cursor.at_live_tail(input.through))
            {
                return Err(mlua::Error::runtime(
                    "peer input does not match the live log tail",
                ));
            }
            if matches!(shutdown, VoluntaryShutdown::Idle) {
                hooks.invoke(&lua, input)?;
            } else {
                tracing::warn!(
                    source = %input.source,
                    through = input.through,
                    peer_lines = input.lines.len(),
                    "Lua executor skipped received peer input at shutdown cutoff"
                );
            }
            continue;
        }
        let frame = LogFrame::decode(&wire);
        let valid = lua
            .app_data_mut::<ReplayCursor>()
            .is_some_and(|mut cursor| cursor.observe(frame.as_ref()));
        if !valid {
            return Err(mlua::Error::runtime("ordered executor log is invalid"));
        }
        match (&callback, frame) {
            (Dispatch::Frame(callback), frame) => {
                if callback.call::<bool>(lua.to_value(&frame)?)? {
                    break;
                }
            }
            (Dispatch::Log { callback, log }, Some(frame)) => {
                let snapshot_end = match frame {
                    LogFrame::Historical {
                        position,
                        seeded,
                        mut row,
                    } => {
                        row.historical = seeded;
                        log.set(position.get(), log_entry_to_lua_table(&lua, &row)?)?;
                        rows.push(row);
                        continue;
                    }
                    LogFrame::SnapshotEnd { through } => {
                        if !subscriptions
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .attachments_within(through)
                        {
                            return Err(mlua::Error::runtime(
                                "ordered snapshot ends before attachment",
                            ));
                        }
                        lua.set_app_data(SubscriptionPhase::SnapshotEnd(through));
                        true
                    }
                    LogFrame::Live { position, row } => {
                        log.set(position.get(), log_entry_to_lua_table(&lua, &row)?)?;
                        rows.push(row);
                        false
                    }
                };
                if !rows.is_empty() {
                    if let Err(error) = callback.call::<()>(log.clone()) {
                        tracing::error!(%error, "detached dispatch invocation failed");
                    }
                    dispatch_subscriptions(&lua, &subscriptions, rows.len(), |range| {
                        (&rows[range]).into()
                    });
                }
                if snapshot_end {
                    lua.set_app_data(SubscriptionPhase::Live);
                }
            }
            (Dispatch::Log { .. }, None) => {}
        }
    }
    Ok(None)
}

struct DrainPrefix {
    consumed_through: usize,
    recorder: Option<Function>,
    finalize: Option<Function>,
}

fn drain_finalization_selected(recorder: &Table) -> mlua::Result<bool> {
    Ok(recorder.raw_get::<Option<bool>>(2)?.unwrap_or(false))
}

fn confirm_drain_receipt(
    append: &AppendClient,
    shutdown_id: NonZeroU64,
    through: NonZeroU64,
    deadline: Instant,
) -> mlua::Result<()> {
    let decision = ActionSettlement {
        shutdown_id,
        subject: DrainSubject::ReceiptConsumed(through),
        record: true,
        row: None,
        forward: None,
    };
    if matches!(
        append.settle_action_blocking(decision, Some(deadline)),
        Ok(AppendOutcome::DrainReceiptConsumed)
    ) {
        Ok(())
    } else {
        Err(mlua::Error::runtime(
            "drain receipt consumption not confirmed",
        ))
    }
}

fn persist_drain_range(
    lua: &Lua,
    consumed_through: &mut usize,
    recorder: Option<&Function>,
    range: &nefor_protocol::executor_append::DrainRange,
    deadline: Instant,
) -> mlua::Result<()> {
    if !range.follows(*consumed_through) {
        return Err(mlua::Error::runtime("drain receipt has a log gap"));
    }
    if let Some(recorder) = recorder {
        let entries = lua.create_table_with_capacity(range.rows.len(), 0)?;
        for (i, row) in range.rows.iter().enumerate() {
            entries.raw_set(i + 1, log_entry_to_lua_table(lua, &row.entry)?)?;
        }
        if Instant::now() >= deadline {
            return Err(mlua::Error::runtime("drain persistence deadline elapsed"));
        }
        if !recorder.call::<bool>(entries)? {
            return Err(mlua::Error::runtime("drain persistence not confirmed"));
        }
    }
    if Instant::now() >= deadline {
        return Err(mlua::Error::runtime("drain settlement deadline elapsed"));
    }
    *consumed_through = usize::try_from(range.through.get()).map_err(mlua::Error::external)?;
    Ok(())
}

#[derive(Clone, Copy, Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum VoluntaryShutdown {
    #[default]
    Idle,
    WaitingForActions(NonZeroU64, Instant),
    Finish(NonZeroU64),
}

impl VoluntaryShutdown {
    fn current(lua: &Lua) -> Self {
        lua.app_data_ref::<Self>()
            .map_or(Self::Idle, |state| *state)
    }
}

fn run_deferred_turn(
    lua: &Lua,
    tasks: &CooperativeTasks,
) -> mlua::Result<(VoluntaryShutdown, bool)> {
    let ran_task = run_one_cooperative_task(lua, tasks)?;
    // The broker can already have queued drain frames when the callback returns.
    let shutdown = if ran_task {
        VoluntaryShutdown::current(lua)
    } else {
        VoluntaryShutdown::Idle
    };
    Ok((shutdown, ran_task))
}

struct ClassificationDelivery {
    callback: RegistryKey,
    canceled: Arc<AtomicBool>,
    outcome: ClassifierOutcome,
}

impl ClassificationDelivery {
    fn invoke(self, lua: &Lua) {
        if self.canceled.load(Ordering::Relaxed) {
            return;
        }
        let result = lua
            .registry_value::<Function>(&self.callback)
            .and_then(|f| {
                let (status, detail) = match &self.outcome {
                    ClassifierOutcome::Safe => ("safe", None),
                    ClassifierOutcome::Unsure => ("unsure", None),
                    ClassifierOutcome::Denied => ("denied", None),
                    ClassifierOutcome::Unavailable { detail } => {
                        ("unavailable", Some(detail.as_str()))
                    }
                };
                f.call::<()>((status, detail))
            });
        if let Err(error) = result {
            tracing::error!(%error, "classifier completion callback failed");
        }
    }
}

fn install_classifier(
    lua: &Lua,
    engine: &Table,
    client: Arc<AppendClient>,
    completions: mpsc::UnboundedSender<ClassificationDelivery>,
) -> mlua::Result<()> {
    engine.set(
        "classify_private_command",
        lua.create_function(
            move |lua,
                  (argv, input, budget_ms, callback): (
                Vec<String>,
                mlua::String,
                u64,
                Function,
            )| {
                if !log_is_live(lua)
                    || !matches!(VoluntaryShutdown::current(lua), VoluntaryShutdown::Idle)
                {
                    return Err(mlua::Error::runtime("classifier is not available"));
                }
                if argv.first().is_none_or(String::is_empty) {
                    return Err(mlua::Error::runtime("invalid classifier command"));
                }
                if budget_ms == 0 {
                    return Err(mlua::Error::runtime("invalid classifier budget"));
                }
                let bytes = input.as_bytes();
                if bytes.is_empty() || bytes.len() > MAX_INPUT {
                    return Err(mlua::Error::runtime("invalid classifier stdin length"));
                }
                let callback = lua.create_registry_value(callback)?;
                let canceled = Arc::new(AtomicBool::new(false));
                let callback_canceled = Arc::clone(&canceled);
                let stop = Arc::new(Mutex::new(None));
                let control = stop.clone();
                let cancel = lua.create_function_mut(move |_, ()| {
                    canceled.store(true, Ordering::Relaxed);
                    if let Some(tx) = control.lock().unwrap_or_else(|p| p.into_inner()).take() {
                        let _ = oneshot::Sender::<()>::send(tx, ());
                    }
                    Ok(())
                });
                // Construct the Lua cancellation handle before admission can start work.
                let cancel = cancel?;
                let (signal, reply) = client
                    .classify(argv, Duration::from_millis(budget_ms), bytes.to_vec())
                    .map_err(|err| {
                        mlua::Error::runtime(format!("classifier request not submitted: {err:?}"))
                    })?;
                let completions = completions.clone();
                let flag = Arc::clone(&callback_canceled);
                tokio::spawn(async move {
                    let outcome = reply.await.unwrap_or_else(|_| {
                        ClassifierOutcome::unavailable("classifier connection closed")
                    });
                    let _ = completions.send(ClassificationDelivery {
                        callback,
                        canceled: flag,
                        outcome,
                    });
                });
                *stop.lock().unwrap_or_else(|p| p.into_inner()) = Some(signal);
                Ok(cancel)
            },
        )?,
    )
}

enum OwnerInput {
    Wire(String),
    Native(process::RuntimeCallback),
    Classification(ClassificationDelivery),
    Continue,
}

struct PluginHooks {
    batch: Option<Function>,
    single: Option<Function>,
}

impl PluginHooks {
    fn invoke(&self, lua: &Lua, input: PeerInput) -> mlua::Result<()> {
        let source = input.source.as_str();
        if let Some(batch) = &self.batch {
            let lines = lua.create_sequence_from(input.lines)?;
            if let Err(error) = batch.call::<()>((source, lines)) {
                tracing::error!(%error, peer = source, "invoke_from_plugin_batch handler raised");
            }
        } else if let Some(single) = &self.single {
            for line in input.lines {
                if let Err(error) = single.call::<()>((source, line)) {
                    tracing::error!(%error, peer = source, "invoke_from_plugin handler raised");
                }
            }
        }
        Ok(())
    }
}

enum SubscriptionPhase {
    Snapshot,
    /// The snapshot through this position is being delivered.
    SnapshotEnd(usize),
    Live,
}

#[derive(Clone, Copy)]
enum SyncProcessPolicy {
    Allow,
    Refuse,
}

fn install_sync_process_refusal(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    lua.set_app_data(SyncProcessPolicy::Allow);
    let globals = lua.globals();
    let os = globals.get::<Table>("os")?;
    let io = globals.get::<Table>("io")?;
    // Install before init so aliases captured before opt-in see the same policy.
    for (table, key, name) in [
        (engine, "exec", "nefor.engine.exec"),
        (&os, "execute", "os.execute"),
        (&io, "popen", "io.popen"),
    ] {
        let original = table.raw_get::<Function>(key)?;
        let guarded = lua.create_function(move |lua, args: mlua::MultiValue| {
            let policy = lua.app_data_ref::<SyncProcessPolicy>().map(|policy| *policy);
            match policy {
                Some(SyncProcessPolicy::Allow) => {}
                Some(SyncProcessPolicy::Refuse) | None => {
                    return Err(mlua::Error::runtime(format!(
                        "{name}: synchronous subprocess calls are disabled by this standalone composition"
                    )));
                }
            }
            original.call::<mlua::MultiValue>(args)
        })?;
        table.raw_set(key, guarded)?;
    }
    engine.raw_set(
        "refuse_sync_processes",
        lua.create_function(|lua, ()| {
            if lua.app_data_ref::<SubscriptionPhase>().is_some() {
                return Err(mlua::Error::runtime(
                    "nefor.engine.refuse_sync_processes: must opt in during config boot",
                ));
            }
            // A config may run subprocesses during boot (installing packages)
            // and then opt in; everything after the opt-in is refused.
            lua.set_app_data(SyncProcessPolicy::Refuse);
            Ok(())
        })?,
    )
}

enum Dispatch {
    Frame(Function),
    Log { callback: Function, log: Table },
}

#[derive(Default)]
struct OwnAppendFrontier(usize);

fn record_append(lua: &Lua, position: NonZeroU64) -> mlua::Result<usize> {
    let position = usize::try_from(position.get())
        .map_err(|_| mlua::Error::runtime("append admission unknown: invalid position"))?;
    if let Some(mut frontier) = lua.app_data_mut::<OwnAppendFrontier>() {
        frontier.0 = frontier.0.max(position);
    }
    Ok(position)
}

fn fold_pending(lua: &Lua, dispatch: &Dispatch, folded: usize) -> bool {
    matches!(dispatch, Dispatch::Log { .. })
        && lua
            .app_data_ref::<OwnAppendFrontier>()
            .is_some_and(|frontier| frontier.0 > folded)
}

fn log_is_live(lua: &Lua) -> bool {
    lua.app_data_ref::<ReplayCursor>()
        .is_some_and(|cursor| cursor.is_live())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn owner_folds_buffered_frames_after_transport_eof() {
        let scratch = tempfile::tempdir().unwrap();
        let observed = scratch.path().join("observed");
        let mut frames = LogFrame::SnapshotEnd { through: 0 }.encode().unwrap() + "\n";
        for (position, payload) in [(1, "first"), (2, "second")] {
            let row = serde_json::from_value(serde_json::json!({
                "ts": "2026-12-02T00:00:00Z", "origin": "fixture", "payload": payload,
            }))
            .unwrap();
            frames.push_str(
                &LogFrame::Live {
                    position: std::num::NonZeroUsize::new(position).unwrap(),
                    row,
                }
                .encode()
                .unwrap(),
            );
            frames.push('\n');
        }
        let (driver, client, mut deliveries) = ExecutorStdio::new(
            Box::pin(std::io::Cursor::new(frames.into_bytes())),
            Box::pin(tokio::io::sink()),
        );
        // Force EOF before the Lua owner can take even the first frame.
        driver.run().await;
        assert!(deliveries.is_closed());
        let source = Source::Callback {
            name: "buffered-eof".into(),
            source: format!(
                r#"return function(frame)
                if frame.phase == "live" then
                    local out = assert(io.open({:?}, "a"))
                    out:write(frame.row.payload, "\n")
                    out:close()
                end
                return false
            end"#,
                observed.to_str().unwrap()
            ),
        };
        let config = ExecutorConfig {
            data_dir: DataDir::new(scratch.path().into()),
            engine_executable: std::env::current_exe().unwrap(),
            shutdown_grace: Duration::from_secs(1),
        };
        assert!(tokio::task::spawn_blocking(move || run_owner(
            source,
            config,
            client,
            &mut deliveries,
            None,
            &RuntimeProcessRegistry::default(),
        )
        .map(|result| result.is_none()))
        .await
        .unwrap()
        .unwrap());
        assert_eq!(
            std::fs::read_to_string(observed).unwrap(),
            "first\nsecond\n"
        );
    }

    #[test]
    fn deferred_turn_observes_shutdown_before_polling_input() -> mlua::Result<()> {
        let request_id = NonZeroU64::MIN;
        let deadline = Instant::now() + Duration::from_secs(1);
        for accepted in [
            VoluntaryShutdown::Idle,
            VoluntaryShutdown::WaitingForActions(request_id, deadline),
            VoluntaryShutdown::Finish(request_id),
        ] {
            let lua = Lua::new();
            lua.set_app_data(VoluntaryShutdown::Idle);
            let task = lua.create_function(move |lua, ()| {
                lua.set_app_data(accepted);
                Ok(())
            })?;
            let tasks = Arc::new(Mutex::new(VecDeque::from([
                lua.create_registry_value(task)?
            ])));

            assert_eq!(run_deferred_turn(&lua, &tasks)?, (accepted, true));
        }
        Ok(())
    }
}
