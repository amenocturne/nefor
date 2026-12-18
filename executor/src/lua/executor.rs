//! Lua owns composition. The pipe driver keeps running even when Lua blocks.

use crate::{
    event_log::{LogEntry, Origin},
    newtypes::{PluginName, Timestamp},
};
use mlua::{Function, Lua, LuaSerdeExt, Table};
use nefor::bus::{
    control::{BusCommand, BusFrame, ProcessError, ProcessName, ProcessObservation},
    frame::{normalize_line, AdmissionError, BoxedReader, BoxedWriter},
};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};

use super::{
    bindings::{
        bus::{dispatch_subscriptions, install_bus_with_attachment, EventSubscriptions},
        engine::{
            install_check_frame, install_defer, install_delivery, install_plugin_list,
            install_publish, install_send,
        },
        plugins::install_remote_plugins,
        process::{self, RuntimeProcessRegistry},
        CooperativeTasks, SendTarget,
    },
    log::log_entry_to_lua_table,
    vm::{
        install_nefor_surface, install_runtime_options, load_init_chunk, run_one_cooperative_task,
    },
};
use crate::{
    events::EventBus,
    executor_stdio::{Client, Stdio},
    paths::DataDir,
};

pub struct ExecutorConfig {
    pub data_dir: DataDir,
    pub engine_executable: PathBuf,
}

pub(crate) async fn run_config(
    reader: BoxedReader,
    writer: BoxedWriter,
    init: PathBuf,
    runtime_argv: Vec<String>,
    config: ExecutorConfig,
) -> anyhow::Result<()> {
    let (stdio, client, deliveries) = Stdio::new();
    let processes = RuntimeProcessRegistry::default();
    let owned = processes.clone();
    let (done, mut owner) = oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    // Do not spawn_blocking: Tokio joins blocking tasks at runtime drop, but
    // EOF must stop the child even if Lua is blocked in a native call.
    std::thread::Builder::new()
        .name("lua-owner".into())
        .spawn(move || {
            let _entered = runtime.enter();
            let _ = done.send(run_owner(
                init,
                runtime_argv,
                config,
                client,
                deliveries,
                &owned,
            ));
        })?;
    let result = tokio::select! {
        result = stdio.run(reader, writer) => result.map_err(anyhow::Error::from),
        result = &mut owner => result.map_err(anyhow::Error::from).and_then(|result| result.map_err(|error| anyhow::anyhow!("{error}"))),
    };
    process::stop_and_reap(&processes).await;
    result
}

fn process_result(frame: BusFrame) -> mlua::Result<()> {
    match frame {
        BusFrame::ProcessResult { error: None, .. } => Ok(()),
        BusFrame::ProcessResult {
            error: Some(error), ..
        } => Err(match error {
            // Typed so `nefor.engine.error_kind` can classify a refused delivery.
            ProcessError::Unavailable { peer } => {
                mlua::Error::external(AdmissionError::Unavailable(peer.to_string()))
            }
            ProcessError::WriterClosed { peer } => {
                mlua::Error::external(AdmissionError::WriterClosed(peer.to_string()))
            }
            ProcessError::Failed { message } => mlua::Error::runtime(message),
        }),
        _ => Err(mlua::Error::runtime("unexpected process operation result")),
    }
}

fn bus_tail(frame: BusFrame) -> mlua::Result<usize> {
    match frame {
        BusFrame::Published { through, .. } | BusFrame::Reading { through, .. } => Ok(through),
        _ => Err(mlua::Error::runtime("unexpected bus operation result")),
    }
}

fn run_owner(
    init: PathBuf,
    runtime_argv: Vec<String>,
    config: ExecutorConfig,
    client: Client,
    mut deliveries: mpsc::UnboundedReceiver<BusFrame>,
    processes: &RuntimeProcessRegistry,
) -> mlua::Result<()> {
    let lua = super::vm::new_composition_lua();
    let nefor = install_nefor_surface(
        &lua,
        config.data_dir,
        move || config.engine_executable.canonicalize(),
        Arc::new(EventBus::new()),
    )?;
    lua.set_app_data(OwnAppendFrontier::default());
    let engine = nefor.get::<Table>("engine")?;
    let subscriptions = Arc::new(Mutex::new(EventSubscriptions::new()));
    let tasks = Arc::new(Mutex::new(VecDeque::new()));
    let (callback_tx, mut callbacks) = mpsc::unbounded_channel();
    install_defer(&lua, &engine, Arc::clone(&tasks))?;
    process::install_process(&lua, &nefor, callback_tx, Arc::clone(processes))?;
    install_sync_process_refusal(&lua, &engine)?;

    let spawn = client.clone();
    install_remote_plugins(&lua, &nefor, move |peer, command, terminal| {
        process_result(spawn.request(|request_id| BusCommand::Spawn {
            request_id,
            peer,
            command,
            foreground: terminal == nefor::bus::TerminalMode::Foreground,
        })?)
    })?;
    let tail = client.clone();
    install_bus_with_attachment(&lua, &nefor, Arc::clone(&subscriptions), move |_| {
        bus_tail(tail.request(|request_id| BusCommand::Publish {
            request_id,
            batch: Vec::new(),
        })?)
    })?;
    let publisher = client.clone();
    let publish = move |lua: &Lua, batch: Vec<LogEntry>| {
        let batch = batch
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()
            .map_err(mlua::Error::external)?;
        let through =
            bus_tail(publisher.request(|request_id| BusCommand::Publish { request_id, batch })?)?;
        record_append(lua, through);
        Ok(through)
    };
    install_publish(&lua, &engine, publish.clone())?;
    install_check_frame(&lua, &engine)?;
    let send = publish.clone();
    install_send(&lua, &engine, move |lua, target, payload| {
        let payload = match normalize_line(payload) {
            Ok(payload) => payload,
            Err(error) => return Ok(Err(error)),
        };
        let target = match target {
            SendTarget::Broadcast => None,
            SendTarget::Targeted(name) => Some(name),
        };
        send(
            lua,
            vec![LogEntry {
                ts: Timestamp::now().to_iso8601(),
                origin: Origin::Step,
                target,
                payload,
            }],
        )
        .map(Ok)
    })?;
    let exit = client.clone();
    engine.set(
        "exit",
        lua.create_function(move |lua, code: i32| {
            lua.set_app_data(ExitRequested);
            exit.exit(code)
        })?,
    )?;
    let close = client.clone();
    engine.set(
        "close_input",
        lua.create_function(move |_, peer: String| {
            let peer = PluginName::new(peer).map_err(mlua::Error::external)?;
            let peer = ProcessName::new(peer.as_str()).map_err(mlua::Error::external)?;
            process_result(close.request(|request_id| BusCommand::CloseInput { request_id, peer })?)
        })?,
    )?;
    let membership = client.clone();
    install_plugin_list(&lua, &engine, move |_| {
        match membership.request(|request_id| BusCommand::Peers { request_id })? {
            BusFrame::Peers { peers, .. } => peers
                .into_iter()
                .map(|name| PluginName::new(name.as_str()).map_err(mlua::Error::external))
                .collect(),
            _ => Err(mlua::Error::runtime("unexpected process list result")),
        }
    })?;
    let delivery = client.clone();
    let deliver = move |peer: PluginName, lines: Vec<String>| {
        let peer = ProcessName::new(peer.as_str()).map_err(mlua::Error::external)?;
        let lines = lines
            .into_iter()
            .map(normalize_line)
            .collect::<Result<Vec<_>, _>>()
            .map_err(mlua::Error::external)?;
        process_result(delivery.request(|request_id| BusCommand::Deliver {
            request_id,
            peer,
            lines,
        })?)
    };
    let single = deliver.clone();
    install_delivery(
        &lua,
        &engine,
        move |_, peer, line| single(peer, vec![line]),
        move |_, peer, lines| deliver(peer, lines),
    )?;
    lua.globals().set("nefor", nefor.clone())?;
    install_runtime_options(&lua, &nefor, &runtime_argv)?;
    load_init_chunk(&lua, &init).map_err(mlua::Error::external)?;
    // A config that exits during init (help, package preparation, a
    // startup error) has nothing more to run.
    if lua.app_data_ref::<ExitRequested>().is_some() {
        return Ok(());
    }
    // A config whose actors read the log through `nefor.bus` defines no dispatch.
    let dispatch = lua.globals().get::<Option<Function>>("dispatch")?;
    let globals = lua.globals();
    let ingress = PluginHooks {
        batch: globals.get::<Function>("invoke_from_plugin_batch").ok(),
        single: globals.get::<Function>("invoke_from_plugin").ok(),
        observation: globals.get::<Function>("on_process_observation").ok(),
    };
    let log = lua.create_table()?;
    let through = bus_tail(client.request(|request_id| BusCommand::ReadFrom {
        request_id,
        position: NonZeroUsize::MIN,
    })?)?;
    lua.set_app_data(if through == 0 {
        SubscriptionPhase::Live
    } else {
        SubscriptionPhase::CatchingUp(through)
    });
    let mut rows = Vec::<LogEntry>::new();
    let mut waiting = None;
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
        // Fold our own append cascade before starting another Lua task.
        let callbacks_ready = log_is_live(&lua) && !fold_pending(&lua, rows.len());
        let ran_task = callbacks_ready
            && run_one_cooperative_task(&lua, &tasks).map_err(mlua::Error::external)?;
        let callbacks_ready = log_is_live(&lua) && !fold_pending(&lua, rows.len());
        // If a Lua handler keeps appending, a native callback waits for the
        // frontier at which we saw it, not for all future appends.
        if log_is_live(&lua) && waiting.is_none() && !callbacks_ready {
            if let Ok(first) = callbacks.try_recv() {
                waiting = Some((
                    first,
                    lua.app_data_ref::<OwnAppendFrontier>().map_or(0, |f| f.0),
                ));
            }
        }
        if waiting
            .as_ref()
            .is_some_and(|(_, mark)| rows.len() >= *mark)
        {
            let (first, _) = waiting.take().expect("pending native callback");
            process::invoke_callback_turn(&lua, &mut callbacks, first);
            continue;
        }
        let input = tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                wire = deliveries.recv() => wire.map(OwnerInput::Wire),
                Some(callback) = callbacks.recv(), if callbacks_ready => Some(OwnerInput::Native(callback)),
                () = std::future::ready(()), if callbacks_ready && (ran_task || catch_up) => Some(OwnerInput::Continue),
            }
        });
        let frame = match input {
            Some(OwnerInput::Wire(frame)) => frame,
            Some(OwnerInput::Native(first)) => {
                process::invoke_callback_turn(&lua, &mut callbacks, first);
                continue;
            }
            Some(OwnerInput::Continue) => continue,
            None => break,
        };
        let (position, row) = match frame {
            BusFrame::Observation {
                through,
                observation,
            } => {
                if rows.len() != through {
                    return Err(mlua::Error::runtime(
                        "process observation does not match the ordered log tail",
                    ));
                }
                ingress.schedule(&lua, &tasks, observation)?;
                continue;
            }
            BusFrame::Entry { position, row } => (
                position,
                serde_json::from_str::<LogEntry>(&row).map_err(mlua::Error::external)?,
            ),
            _ => return Err(mlua::Error::runtime("expected an ordered bus entry")),
        };
        if position.get() != rows.len() + 1 {
            return Err(mlua::Error::runtime("ordered executor log has a gap"));
        }
        let view = log_entry_to_lua_table(&lua, &row)?;
        if super::bindings::bus::is_resumed(&lua, position.get())? {
            view.set("historical", true)?;
        }
        log.set(position.get(), view)?;
        rows.push(row);
        if matches!(lua.app_data_ref::<SubscriptionPhase>().as_deref(), Some(SubscriptionPhase::CatchingUp(through)) if rows.len() < *through)
        {
            continue;
        }
        lua.set_app_data(SubscriptionPhase::Live);
        if let Some(dispatch) = &dispatch {
            if let Err(error) = dispatch.call::<()>(log.clone()) {
                tracing::error!(%error, "dispatch invocation failed");
            }
        }
        dispatch_subscriptions(&lua, &subscriptions, rows.len(), |range| {
            (&rows[range]).into()
        });
    }
    Ok(())
}

struct ExitRequested;

enum OwnerInput {
    Wire(BusFrame),
    Native(process::RuntimeCallback),
    Continue,
}

#[derive(Clone)]
struct PluginHooks {
    batch: Option<Function>,
    single: Option<Function>,
    observation: Option<Function>,
}

impl PluginHooks {
    fn schedule(
        &self,
        lua: &Lua,
        tasks: &CooperativeTasks,
        observation: ProcessObservation,
    ) -> mlua::Result<()> {
        let installed = match observation {
            ProcessObservation::Stdout { .. } => self.batch.is_some() || self.single.is_some(),
            _ => self.observation.is_some(),
        };
        if !installed {
            return Ok(());
        }
        // A terminal frame can already be in the pipe when stdout publishes.
        // The next owner turn waits for those rows to be dispatched, while
        // the same reader keeps taking them from the pipe.
        let hooks = self.clone();
        let mut observation = Some(observation);
        let callback = lua.create_function_mut(move |lua, ()| {
            hooks.invoke(lua, observation.take().expect("cooperative task runs once"))
        })?;
        let task = lua.create_registry_value(callback)?;
        tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(task);
        Ok(())
    }

    fn invoke(&self, lua: &Lua, observation: ProcessObservation) -> mlua::Result<()> {
        if let ProcessObservation::Stdout { peer, lines } = observation {
            let source = peer.as_str();
            if let Some(batch) = &self.batch {
                let lines = lua.create_sequence_from(lines)?;
                if let Err(error) = batch.call::<()>((source, lines)) {
                    tracing::error!(%error, peer = source, "invoke_from_plugin_batch handler raised");
                }
            } else if let Some(single) = &self.single {
                for line in lines {
                    if let Err(error) = single.call::<()>((source, line)) {
                        tracing::error!(%error, peer = source, "invoke_from_plugin handler raised");
                    }
                }
            }
        } else if let Some(callback) = &self.observation {
            if let Err(error) = callback.call::<()>(lua.to_value(&observation)?) {
                tracing::error!(%error, ?observation, "on_process_observation handler raised");
            }
        }
        Ok(())
    }
}

enum SubscriptionPhase {
    CatchingUp(usize),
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

#[derive(Default)]
struct OwnAppendFrontier(usize);

fn record_append(lua: &Lua, position: usize) {
    if let Some(mut frontier) = lua.app_data_mut::<OwnAppendFrontier>() {
        frontier.0 = frontier.0.max(position);
    }
}

fn fold_pending(lua: &Lua, folded: usize) -> bool {
    lua.app_data_ref::<OwnAppendFrontier>()
        .is_some_and(|frontier| frontier.0 > folded)
}

fn log_is_live(lua: &Lua) -> bool {
    matches!(
        lua.app_data_ref::<SubscriptionPhase>().as_deref(),
        Some(SubscriptionPhase::Live)
    )
}
