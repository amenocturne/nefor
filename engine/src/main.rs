//! `nefor` engine entry point.
//!
//! Startup sequence:
//!
//! 1. Parse CLI (`--config`, `--data-dir`, optional Lua argv).
//! 2. Resolve the config and data dirs, then initialize tracing at the selected\n//!    file path or on stderr.
//! 3. Boot the Lua VM with a [`BrokerOps`] routing sink and run
//!    `init.lua`. Cache the global `dispatch` function — fatal if missing.
//! 4. Build a [`Broker`], spawn every registered plugin, install a `ctrl_c`
//!    interrupt reporter, and run the broker until Lua requests shutdown.
//!
//! Per D-02 the engine is pure glue: no plugins registered → log a message
//! and exit cleanly. No UI, no bundled harness. The engine is fully
//! session-blind: it owns no session id, writes no on-disk log, and does
//! not parse envelope bodies. Cross-session persistence / resumption /
//! impersonation are the responsibility of `lua/libs/sessions`.

mod cli;
mod config;
mod error;

use nefor_launch::log;

use std::sync::{Arc, Mutex};

use anyhow::Context as _;

use crate::cli::runtime_argv_from_cli;
use crate::error::NeforError;
use nefor::ncp::{
    spawn_plugin, Broker, BrokerOps, BrokerShared, PluginRegistry, PluginSpec, SharedPluginRegistry,
};
use nefor_lua_executor::events::EventBus;
use nefor_lua_executor::lua::bindings::EngineOps;
use nefor_lua_executor::lua::LuaHost;

#[cfg(unix)]
mod generation;

fn main() -> anyhow::Result<()> {
    #[cfg(unix)]
    if let Some(entry) = generation::Entry::detect()? {
        std::process::exit(entry.run()?);
    }
    direct()
}

#[tokio::main]
async fn direct() -> anyhow::Result<()> {
    let args = cli::parse();
    let runtime_argv = runtime_argv_from_cli(&args);
    let config_dir = config::resolve_config(&args)
        .map_err(NeforError::from)
        .context("resolving config directory")?;

    // Resolve the data dir and propagate it to the environment so every
    // spawned plugin subprocess inherits the canonical value. The CLI flag
    // takes highest precedence; if neither flag nor env var is set, the
    // XDG default lands in the env var so plugin processes see the same
    // path the engine resolved (otherwise a plugin reading
    // `os.getenv("NEFOR_DATA_DIR")` on a default-layout install would get
    // nil and silently fall back to its own resolver).
    let data_dir = config::resolve_data(&args)
        .map_err(NeforError::from)
        .context("resolving data directory")?;
    // SAFETY: single-threaded at this point, before any thread spawns.
    unsafe {
        std::env::set_var("NEFOR_CONFIG_DIR", config_dir.as_path());
        std::env::set_var("NEFOR_DATA_DIR", data_dir.as_path());
    }

    let log_destination = config::resolve_log_destination(&args, &data_dir);
    if let Err(e) = log::init(&log_destination) {
        eprintln!("nefor: failed to initialize logging at {log_destination}: {e}");
        std::process::exit(1);
    }

    // Route panics through tracing so a hard engine death leaves evidence at
    // the selected log destination — the default hook prints to stderr, which the TUI plugin's
    // alternate screen owns and erases. Chained before the default hook so
    // stderr still gets the message when it survives.
    {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "unknown".to_owned());
            tracing::error!(%location, panic = %info, "engine panicked");
            default_hook(info);
        }));
    }

    tracing::info!(
        config_dir = %config_dir,
        data_dir = %data_dir,
        log_destination = %log_destination,
        "nefor starting"
    );

    // The engine owns no session id and writes no jsonl — those concerns
    // live in `lua/libs/sessions`. The broker's shared state is purely
    // an in-memory event log + connection map.
    let shared = Arc::new(Mutex::new(BrokerShared::new()));
    let engine_ops: Arc<dyn EngineOps> = Arc::new(BrokerOps::new(Arc::clone(&shared)));

    let bus = Arc::new(EventBus::new());
    let plugins: SharedPluginRegistry = Arc::new(Mutex::new(PluginRegistry::new()));
    let mut host = LuaHost::new(
        Arc::clone(&bus),
        Arc::clone(&plugins),
        engine_ops,
        data_dir.clone(),
    )
    .map_err(NeforError::from)
    .context("initializing Lua VM")?;

    host.set_runtime_options(&runtime_argv);

    let init_lua = config_dir.as_path().join("init.lua");
    if init_lua.exists() {
        host.load_init(&init_lua)
            .await
            .map_err(NeforError::from)
            .with_context(|| format!("loading {}", init_lua.display()))?;
        tracing::info!(path = %init_lua.display(), "init.lua loaded");
    } else {
        eprintln!(
            "nefor: no init.lua found at {}. \
             Set NEFOR_CONFIG_DIR or pass --config <DIR> pointing at a directory \
             that contains init.lua. See README for install instructions.",
            init_lua.display()
        );
        std::process::exit(1);
    }

    // Cache dispatch now — fatal if init.lua didn't define one.
    host.cache_dispatch()
        .map_err(NeforError::from)
        .context("caching dispatch function from init.lua")?;

    run_serve(host, plugins, shared, &log_destination).await
}

/// Standard run loop — broker until shutdown.
async fn run_serve(
    host: LuaHost,
    plugins: SharedPluginRegistry,
    shared: Arc<Mutex<BrokerShared>>,
    log_destination: &log::LogDestination,
) -> anyhow::Result<()> {
    let specs = drain_specs(&plugins);

    if specs.is_empty() {
        tracing::info!(
            "no plugins registered; exiting. See examples/nefor-agent/init.lua for an example config."
        );
        drop(host);
        return Ok(());
    }

    let mut broker = Broker::new(Arc::clone(&shared), host);
    spawn_specs(&mut broker, &specs);

    let abnormal_exits = broker.abnormal_exits_handle();
    let (exit_code, exit_requested) = broker.requested_exit_code_handle();
    let interrupt = broker.interrupt_handle();
    let ctrl_c_task = tokio::spawn(async move {
        if let Ok(()) = tokio::signal::ctrl_c().await {
            tracing::info!("ctrl_c received; reporting interrupt to composition");
            interrupt.interrupt().await;
        }
    });

    let stop_reason = broker.run().await;
    tracing::info!(?stop_reason, "broker stopped");
    ctrl_c_task.abort();

    // Abnormal exits reported here, after the broker (and any TUI plugin's
    // alternate screen) is gone. Live tracing stays in nefor.log so it cannot
    // mutate a terminal-owned framebuffer behind the renderer's back.
    let exits = match abnormal_exits.lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    for (name, code) in &exits {
        eprintln!(
            "nefor: plugin '{name}' exited abnormally ({code}); see {} for details",
            log_destination
        );
    }

    if exit_requested.load(std::sync::atomic::Ordering::SeqCst) {
        std::process::exit(exit_code.load(std::sync::atomic::Ordering::SeqCst));
    }

    Ok(())
}

/// Drain the registry under the lock; returns the contained specs.
fn drain_specs(plugins: &SharedPluginRegistry) -> Vec<PluginSpec> {
    let mut guard = match plugins.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.drain()
}

/// Spawn every spec, attaching the resulting transport to the broker.
fn spawn_specs(broker: &mut Broker, specs: &[PluginSpec]) {
    for spec in specs {
        match spawn_plugin(spec) {
            Ok(transport) => {
                let id = broker.attach_transport(transport, spec.name.clone());
                tracing::info!(
                    plugin = %spec.name,
                    command = ?spec.command,
                    conn = %id,
                    "plugin spawned"
                );
            }
            Err(e) => {
                tracing::error!(
                    plugin = %spec.name,
                    command = ?spec.command,
                    error = %e,
                    "failed to spawn plugin"
                );
                broker.queue_process_fact(
                    spec.name.clone(),
                    nefor::ncp::transport::ExitOutcome::SpawnFailure {
                        reason: e.to_string(),
                    },
                );
            }
        }
    }
}
