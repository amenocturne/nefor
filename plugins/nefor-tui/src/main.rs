//! nefor-tui binary entrypoint.
//!
//! Phase 6 wiring: NCP handshake on stdin/stdout, raw-mode + /dev/tty for
//! terminal output, crossterm event stream into the engine. Receives
//! `event`-shaped envelopes from peers (e.g. `chat.stream.delta` from a
//! provider via `agentic_workflow.for_provider`'s outer adapter) and
//! routes them into the user-authored Lua composition via
//! `Engine::dispatch_envelope_body`. Egress (`tui.emit` / `tui.send_to`
//! from Lua) lands on stdout as `PluginOutgoing::event(body)`.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use crossterm::event::{Event, EventStream};
use crossterm::terminal::size as term_size;
use futures::StreamExt;
use nefor_protocol::{Body, Envelope, PluginOutgoing, SystemBody};
use tokio::sync::mpsc;
use tokio::time::interval;

use nefor_plugin_sdk::{
    await_ready_ok, checked_send, spawn_stdin_reader, spawn_stdout_writer, TransportError,
};
use nefor_tui::clipboard_image::{is_clipboard_image_paste_key, save_system_clipboard_image};
use nefor_tui::engine::Engine;
use nefor_tui::error::TuiError;
use nefor_tui::input::from_key_event;
use nefor_tui::mouse::from_crossterm as from_mouse_event;
use nefor_tui::transport::drain_emits_to_writer;

mod private_channel;
mod recovery;

const CHANNEL_CAP: usize = 128;
use nefor_tui::tty::{open_tty, RawModeGuard};

const PROTOCOL_VERSION: &str = "0.1";

/// Default scenario when no `--script` flag is supplied. Useful for
/// `cargo run -p nefor-tui` smoke runs and `cargo install` users who
/// haven't picked a chat composition yet. The real chat surface lives
/// at `examples/nefor-agent/chat/init.lua` and gets loaded via `--script <path>`.
const PLACEHOLDER_SCENARIO: &str = r#"
    tui.start {
      initial_state = { count = 0 },
      view = function(s)
        return tui.column { gap = 0, children = {
          tui.padding { value = 1, child = tui.text { content = "count: " .. tostring(s.count) } },
          tui.text { content = "press space; q to quit; pass --script <path> to load a real composition" },
        }}
      end,
      update = function(msg, s)
        if msg.kind == "key.space" then return { count = s.count + 1 }, {} end
        if msg.kind == "key.q" then return s, { { kind = "exit" } } end
        return s, {}
      end,
    }
"#;

/// Parse `--script <path>` (or `-s <path>`) and `--lua-root <dir>` out of
/// `std::env::args`. Hand-rolled, no external dep — clap would just slow
/// build times for what is structurally a two-flag CLI. Unrecognised flags
/// abort the run with a usage hint so a typo doesn't silently load the
/// placeholder.
fn parse_flags() -> Result<(Option<PathBuf>, Option<PathBuf>, bool), String> {
    let mut iter = std::env::args().skip(1);
    let mut script: Option<PathBuf> = None;
    let mut lua_root: Option<PathBuf> = None;
    let mut private_channel = false;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--private-channel" => private_channel = true,
            "-s" | "--script" => {
                let path = iter
                    .next()
                    .ok_or_else(|| "nefor-tui: --script requires a path argument".to_string())?;
                script = Some(PathBuf::from(path));
            }
            "--lua-root" => {
                let path = iter
                    .next()
                    .ok_or_else(|| "nefor-tui: --lua-root requires a path argument".to_string())?;
                lua_root = Some(PathBuf::from(path));
            }
            "-h" | "--help" => {
                return Err("Usage: nefor-tui [--script <path>] [--lua-root <dir>]\n\n\
                     --script <path>   Load a Lua composition that calls tui.start { ... }.\n\
                     --lua-root <dir>  Shared lua/ tree for the composition's requires\n\
                     \x20                 (same contract as mag-plugin's --lua-root; exported\n\
                     \x20                 as NEFOR_LUA_DIR / NEFOR_TUI_LUA_DIR for the script).\n\
                     --help            Show this message.\n"
                    .to_string());
            }
            other => {
                return Err(format!(
                    "nefor-tui: unknown argument `{other}` (use --help for usage)"
                ));
            }
        }
    }
    Ok((script, lua_root, private_channel))
}

/// Export `--lua-root` to the script via the env vars the composition
/// already honors (`pick_dir` in examples/nefor-agent/chat/init.lua). Spawn specs carry
/// no env map, so a composition resolving its lua tree from a non-env
/// source (e.g. nefor-team reading NEFOR_DEV_DIR from .env.local) has no
/// other way to thread the tree into this process. Pre-set env wins —
/// the operator's explicit environment outranks the composition's argv.
/// Both vars are candidates, not mandates: the script validates each with
/// a sentinel file and falls back down its candidate list when absent.
fn export_lua_root(lua_root: &std::path::Path) {
    // SAFETY: called from the synchronous main before the tokio runtime
    // (and any other thread) starts.
    unsafe {
        if std::env::var_os("NEFOR_LUA_DIR").is_none_or(|v| v.is_empty()) {
            std::env::set_var("NEFOR_LUA_DIR", lua_root);
        }
        if std::env::var_os("NEFOR_TUI_LUA_DIR").is_none_or(|v| v.is_empty()) {
            if let Some(root) = lua_root.parent() {
                std::env::set_var("NEFOR_TUI_LUA_DIR", root.join("plugins/nefor-tui/lua"));
            }
        }
    }
}

/// Export the script's own directory as the example-chat dir candidate.
/// The composition script (`chat/init.lua`) is loaded under the chunk name
/// "scenario", so it cannot self-locate — but its submodules are by
/// construction its siblings, and this process knows the path it was told
/// to load. Same pre-set-env-wins / sentinel-validated semantics as
/// `export_lua_root`.
fn export_script_dir(script: &std::path::Path) {
    // SAFETY: called from the synchronous main before the tokio runtime
    // (and any other thread) starts.
    unsafe {
        if std::env::var_os("NEFOR_EXAMPLE_CHAT_DIR").is_none_or(|v| v.is_empty()) {
            if let Some(dir) = script.parent() {
                std::env::set_var("NEFOR_EXAMPLE_CHAT_DIR", dir);
            }
        }
    }
}

/// Read the `--script` file (UTF-8, no encoding sniffing) and feed it to
/// the engine. Errors carry the path so a missing/wrong file is obvious.
fn load_script_or_placeholder(
    engine: &mut Engine,
    script: Option<&PathBuf>,
) -> Result<(), TuiError> {
    match script {
        Some(path) => {
            let src = std::fs::read_to_string(path).map_err(|e| {
                TuiError::Io(std::io::Error::other(format!(
                    "nefor-tui: failed to read --script {}: {e}",
                    path.display()
                )))
            })?;
            engine.load_scenario(&src)
        }
        None => engine.load_scenario(PLACEHOLDER_SCENARIO),
    }
}

fn init_tracing() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer as _;

    let debug_dir = std::env::var("NEFOR_DEBUG").ok().and_then(|v| {
        if v == "1" || v.eq_ignore_ascii_case("true") || v.is_empty() {
            let base = std::env::var("NEFOR_DATA_DIR")
                .ok()
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .map(|h| std::path::PathBuf::from(h).join(".local/share/nefor"))
                });
            base.map(|d| d.join("debug"))
        } else {
            Some(std::path::PathBuf::from(v))
        }
    });

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        );

    if let Some(dir) = debug_dir {
        let _ = std::fs::create_dir_all(&dir);
        let file_appender = tracing_appender::rolling::never(&dir, "nefor-tui.log");
        let file_layer = tracing_subscriber::fmt::layer()
            .with_writer(file_appender)
            .with_ansi(false)
            .with_filter(tracing_subscriber::EnvFilter::new("debug"));
        tracing_subscriber::registry()
            .with(stderr_layer)
            .with(file_layer)
            .init();
        let crash_dir = dir.clone();
        std::panic::set_hook(Box::new(move |info| {
            let msg = format!("{info}");
            let bt = std::backtrace::Backtrace::force_capture();
            let crash = format!("{msg}\n\nBacktrace:\n{bt}");
            let path = crash_dir.join("nefor-tui-crash.log");
            let _ = std::fs::write(&path, &crash);
            eprintln!("nefor-tui: panic (written to {})\n{msg}", path.display());
        }));
    } else {
        tracing_subscriber::registry().with(stderr_layer).init();
    }
}

fn main() -> ExitCode {
    // Flag parsing and env export happen before the tokio runtime spawns
    // worker threads — `export_lua_root` mutates the process environment,
    // which is only sound while the process is single-threaded.
    let (script, lua_root, private_channel) = match parse_flags() {
        Ok(f) => f,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    if let Some(root) = &lua_root {
        export_lua_root(root);
    }
    if let Some(script) = &script {
        export_script_dir(script);
    }
    async_main(script, private_channel)
}

#[tokio::main]
async fn async_main(script: Option<PathBuf>, private_channel: bool) -> ExitCode {
    init_tracing();

    let result = if private_channel {
        private_channel::run(script.as_ref()).await
    } else {
        run(script.as_ref()).await
    };

    // `tokio::io::stdin()` parks a blocking reader thread the runtime
    // cannot cancel; letting `tokio::main` drop the runtime would hang
    // forever waiting for that thread to finish a `next_line().await`
    // that never returns. Bypass the runtime drop with `process::exit`
    // — by this point the terminal has already been restored via
    // `RawModeGuard`'s Drop in `run`, so this is a clean exit.
    match result {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            tracing::error!(error = %e, "nefor-tui exited with error");
            eprintln!("nefor-tui: {e}");
            std::process::exit(1)
        }
    }
}

async fn run(script: Option<&PathBuf>) -> Result<(), TuiError> {
    // Stdout writer first so the handshake can land cleanly.
    let (out_tx, _writer_handle) = spawn_stdout_writer(CHANNEL_CAP);
    let (in_tx, mut in_rx) = mpsc::channel::<Result<Envelope, TransportError>>(CHANNEL_CAP);
    let _reader_handle = spawn_stdin_reader(in_tx);

    checked_send(
        &out_tx,
        PluginOutgoing::system(SystemBody::Ready {
            protocol_version: PROTOCOL_VERSION.into(),
        }),
    )
    .await?;

    let engine_version = tokio::select! {
        result = await_ready_ok(&mut in_rx) => result?,
        _ = out_tx.closed() => return Err(TransportError::WriterClosed.into()),
    };
    tracing::info!(engine_version = %engine_version, "ready");

    run_terminal(script, out_tx, Ingress::Ncp(in_rx)).await
}

enum Incoming {
    Display(Envelope),
    ExecutorLost(nefor_protocol::private_executor::ExecutorLoss),
}

enum Ingress {
    Ncp(mpsc::Receiver<Result<Envelope, TransportError>>),
    Private(
        mpsc::Receiver<Result<Incoming, TransportError>>,
        mpsc::Sender<recovery::Request>,
    ),
}

impl Ingress {
    async fn recv(&mut self) -> Option<Result<Incoming, TransportError>> {
        match self {
            Self::Ncp(rx) => rx.recv().await.map(|frame| frame.map(Incoming::Display)),
            Self::Private(rx, _) => rx.recv().await,
        }
    }

    fn try_recv(&mut self) -> Result<Result<Incoming, TransportError>, mpsc::error::TryRecvError> {
        match self {
            Self::Ncp(rx) => rx.try_recv().map(|frame| frame.map(Incoming::Display)),
            Self::Private(rx, _) => rx.try_recv(),
        }
    }
}

fn terminal_engine(script: Option<&PathBuf>, private: bool) -> Result<Engine, TuiError> {
    let (cols, rows) = term_size().unwrap_or((80, 24));
    let mut engine = Engine::new(cols, rows)?;
    let tui: mlua::Table = engine.lua().globals().get("tui")?;
    tui.set("_private_channel", private)?;
    load_script_or_placeholder(&mut engine, script)?;
    Ok(engine)
}

fn process_incoming(
    incoming: Incoming,
    engine: &mut Engine,
    state: &mut recovery::TerminalState,
    shutdown: &mut bool,
    tty: &mut impl std::io::Write,
    last_render: &mut std::time::Instant,
) -> Result<(), TuiError> {
    match incoming {
        Incoming::ExecutorLost(loss) => {
            let parked = recovery::Parked::new(loss, engine);
            parked.paint(tty)?;
            *state = recovery::TerminalState::Parked(parked);
        }
        Incoming::Display(env) if !matches!(state, recovery::TerminalState::Parked(_)) => {
            if process_envelope(engine, env, shutdown) {
                paint(engine, tty, last_render)?;
            }
        }
        Incoming::Display(_) => {}
    }
    Ok(())
}

async fn run_terminal(
    script: Option<&PathBuf>,
    out_tx: mpsc::Sender<PluginOutgoing>,
    mut in_rx: Ingress,
) -> Result<(), TuiError> {
    use recovery::TerminalState;
    // Bring up the terminal *after* the handshake so an early reject
    // doesn't clobber the user's cooked-mode tty.
    let tty_writer = open_tty()?;
    let mut tty_main = open_tty()?;
    let _guard = RawModeGuard::enter(tty_writer)?;

    let mut engine = terminal_engine(script, matches!(in_rx, Ingress::Private(..)))?;
    let mut state = TerminalState::Live;

    // Flush any emit-queue entries the script produced at load time
    // (e.g. an initial `tui.emit { kind = "nefor-tui.hello" }` style
    // self-advertisement). The placeholder produces nothing here; chat
    // compositions may.
    drain_emits_to_writer(&mut engine, &out_tx).await?;

    let mut term_events = EventStream::new();
    // ~60Hz tick for animation primitives. The arm is always armed —
    // when no animation is active, `mark_animation_tick` is skipped and
    // `render_if_dirty` returns `None`, so the loop just goes back to
    // sleep.
    let mut anim_tick = interval(Duration::from_millis(16));
    let mut last_render = std::time::Instant::now();
    const MIN_RENDER_INTERVAL: Duration = Duration::from_millis(8);
    // 1Hz wall-clock tick for live elapsed-ms labels — run-panel node
    // "running 18s" badges, the [thinking… 5s] turn-elapsed counter,
    // etc. The Lua composition formats these labels against
    // `tui.now_ms()` at paint time, so the *value* changes once per
    // second even though no event fires; without a periodic mark-
    // dirty the renderer stays clean and the label visibly freezes
    // until the next user keystroke or bus envelope. Ticking at 1Hz
    // matches the second-resolution of the labels themselves — going
    // higher just burns CPU and battery for no visible difference
    // (Bug A5 per-second rerender). The 60Hz animation tick is
    // independent and continues to serve sub-second animation
    // primitives (toast slide, spinner, …).
    let mut wallclock_tick = interval(Duration::from_secs(1));
    'terminal: loop {
        tokio::select! {
            _ = out_tx.closed() => return Err(TransportError::WriterClosed.into()),
            maybe_env = in_rx.recv() => match maybe_env {
                Some(Ok(env)) => {
                    let mut shutdown = false;
                    process_incoming(env, &mut engine, &mut state, &mut shutdown, &mut tty_main, &mut last_render)?;
                    if shutdown { break; }
                    // Drain any further pending envelopes in this tick
                    // before we paint. Post batch-protocol refactor the
                    // engine's per-peer dispatch hands the wrapper a
                    // batch of envelopes (e.g. an entire replay burst on
                    // /resume) and the wrapper's `to_plugin(envs)`
                    // delivers them back-to-back to our stdin. Without
                    // this drain each line iterates the outer loop
                    // separately, triggering its own render — N replayed
                    // chat.stream.delta envelopes meant N reconciler
                    // passes and N terminal writes, which made /resume
                    // visibly re-stream the prior session line by line.
                    // try_recv-style drain absorbs the burst into a
                    // single state-mutation pass, then the post-loop
                    // `render_if_dirty` paints the final transcript
                    // exactly once, except for the already-throttled
                    // resume-progress control envelopes painted below.
                    //
                    // Cap the drain at MAX_DRAIN_PER_TICK so a sustained
                    // high-rate stream (a runaway provider streaming
                    // ~25 deltas/sec) can't starve the `term_events`
                    // branch of the outer select. Without this cap, the
                    // user's ESC / Ctrl+C / Ctrl+D presses queue at
                    // crossterm's level but never get polled — the inner
                    // drain only exits when the channel goes momentarily
                    // empty, and a back-to-back delta burst rarely
                    // affords that gap. Bounded drain gives terminal
                    // events a deterministic upper bound on input
                    // latency (~one tick per 32 envelopes); the next
                    // outer-loop iteration resumes the drain.
                    const MAX_DRAIN_PER_TICK: usize = 32;
                    let mut drained = 0;
                    while drained < MAX_DRAIN_PER_TICK {
                        match in_rx.try_recv() {
                            Ok(Ok(e)) => {
                                process_incoming(e, &mut engine, &mut state, &mut shutdown, &mut tty_main, &mut last_render)?;
                                if shutdown { break; }
                                drained += 1;
                            }
                            Ok(Err(TransportError::Parse(e))) => {
                                tracing::warn!(error = %e, "stdin parse error");
                                drained += 1;
                            }
                            Ok(Err(error)) => return Err(error.into()),
                            Err(_) => break, // channel empty for this tick
                        }
                    }
                    if shutdown { break; }
                }
                Some(Err(TransportError::Parse(e))) => tracing::warn!(error = %e, "stdin parse error"),
                Some(Err(error)) => return Err(error.into()),
                None => break,
            },
            maybe_evt = term_events.next() => {
                let Some(first) = maybe_evt else { break };
                // Keep the bounded synchronous drain: EventStream and
                // poll/read share crossterm's internal parser state.
                let queued = std::iter::from_fn(|| {
                    match crossterm::event::poll(Duration::ZERO) {
                        Ok(true) => Some(crossterm::event::read()),
                        _ => None,
                    }
                });
                let events = std::iter::once(first).chain(queued.take(64));
                match &mut state {
                    TerminalState::Live => pump_terminal_events(&mut engine, &mut tty_main, &mut last_render, events)?,
                    TerminalState::Parked(parked) => {
                        let mut request = None;
                        for event in events {
                            let event = event?;
                            if request.is_some() {
                                if recovery::quits(&event) { break 'terminal; }
                                continue;
                            }
                            match parked.event(event) {
                                recovery::Action::Quit => break 'terminal,
                                recovery::Action::Open(open) => request = Some(open),
                                recovery::Action::None => {},
                            }
                        }
                        if let Some(request) = request {
                            let Ingress::Private(_, out) = &in_rx else { unreachable!() };
                            engine = terminal_engine(script, true)?;
                            request.seed(&mut engine)?;
                            out.send(request).await.map_err(|_| TransportError::WriterClosed)?;
                            state = TerminalState::Opening;
                            crossterm::execute!(tty_main, crossterm::terminal::Clear(crossterm::terminal::ClearType::All))?;
                        } else {
                            parked.paint(&mut tty_main)?;
                        }
                    }
                    TerminalState::Opening => for event in events {
                        let event = event?;
                        if recovery::quits(&event) { break 'terminal; }
                        if let Event::Resize(w,h) = event { engine.handle_resize(w,h)?; }
                    },
                }
            },
            _ = anim_tick.tick(), if matches!(state, TerminalState::Live) => {
                if engine.has_scheduled_dispatches() {
                    engine.drive_scheduled_dispatches()?;
                }
                if engine.has_active_animations() {
                    engine.mark_animation_tick();
                }
                // Continuous-tick auto-scroll while the user holds the
                // cursor motionless past a captured selectable's edge:
                // crossterm only emits `Drag` events on cursor MOTION, so
                // the per-Drag scroll path stalls when the cursor stops.
                // The latch armed by `auto_scroll_for_drag` keeps
                // advancing `scroll_y` here, gated by an internal
                // interval so the speed feels controllable. No-op when
                // the latch is clear.
                if engine.has_drag_auto_scroll_latch() {
                    engine.drive_drag_auto_scroll_tick();
                }
            }
            _ = wallclock_tick.tick(), if !matches!(state, TerminalState::Parked(_)) => {
                // Force a repaint so live elapsed-ms labels (run-panel node
                // 'running Ns', [thinking… Ns]) advance even when no
                // bus envelope or keystroke arrives. The Lua composition
                // re-reads tui.now_ms() at paint time, so flipping the
                // dirty flag is enough — no state change required.
                engine.mark_animation_tick();
            }
        }

        // Drain Lua egress before painting — the user expects a single
        // pass: handle event → emit messages → repaint reflecting the
        // new state.
        match state {
            TerminalState::Parked(_) => continue,
            TerminalState::Opening => {
                // The old input queue is gone with the old VM. Suppress any
                // output generated by rendering/replaying the new opening.
                engine.take_emit_queue();
                // A replay completion and queued terminal events can both be
                // ready. Drain those events under the opening gate, including
                // a burst larger than a single terminal-pump batch.
                if recovery::opened(&engine)? && !crossterm::event::poll(Duration::ZERO)? {
                    state = TerminalState::Live;
                }
            }
            TerminalState::Live => drain_emits_to_writer(&mut engine, &out_tx).await?,
        }

        if last_render.elapsed() >= MIN_RENDER_INTERVAL {
            paint(&mut engine, &mut tty_main, &mut last_render)?;
        }
        if engine.exit_requested() {
            break;
        }
    }

    // Best-effort: clear the alt-screen-style state by writing a final
    // SGR reset so the user's prompt doesn't inherit colors.
    let _ = tty_main.write_all(b"\x1b[0m");
    let _ = tty_main.flush();
    drop(tty_main);
    let _ = out_tx; // keep writer alive until end of run
    Ok(())
}

fn pump_terminal_events(
    engine: &mut Engine,
    tty: &mut impl std::io::Write,
    last_render: &mut std::time::Instant,
    events: impl IntoIterator<Item = std::io::Result<Event>>,
) -> Result<(), TuiError> {
    enum Action {
        Key(nefor_tui::input::KeyMessage),
        Mouse(nefor_tui::mouse::MouseMessage),
        Paste(String),
    }

    for event in events {
        let action = match event {
            Ok(Event::Key(key)) => from_key_event(&key).map(Action::Key),
            Ok(Event::Mouse(mouse)) => from_mouse_event(&mouse).map(Action::Mouse),
            Ok(Event::Paste(text)) if !text.is_empty() => Some(Action::Paste(text)),
            Ok(Event::Resize(w, h)) => {
                engine.handle_resize(w, h)?;
                None
            }
            Err(e) => {
                tracing::warn!(error = %e, "crossterm event error");
                None
            }
            _ => None,
        };
        let Some(action) = action else { continue };

        // Focus, the controlled draft, and mouse hit rectangles all come
        // from the painted tree. Don't let frame throttling route another
        // action against old state, or reconcile without painting.
        paint(engine, tty, last_render)?;
        if engine.needs_render() {
            return Err(TuiError::InputFrameSkipped);
        }
        match action {
            Action::Key(key) => {
                if is_clipboard_image_paste_key(&key) && engine.has_focused_text_input()? {
                    match save_system_clipboard_image() {
                        Ok(Some(path)) => {
                            engine.handle_paste(&path.to_string_lossy())?;
                            continue;
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!(error = %e, "clipboard image paste failed"),
                    }
                }
                engine.handle_key(key)?;
            }
            Action::Mouse(mouse) => engine.handle_mouse(mouse)?,
            Action::Paste(text) => engine.handle_paste(&text)?,
        }
    }
    Ok(())
}

fn paint(
    engine: &mut Engine,
    tty: &mut impl std::io::Write,
    last_render: &mut std::time::Instant,
) -> Result<(), TuiError> {
    if let Some(bytes) = engine.render_if_dirty()? {
        tty.write_all(&bytes)?;
        tty.flush()?;
        *last_render = std::time::Instant::now();
    }
    Ok(())
}

/// Dispatch one inbound envelope to the engine. System messages are
/// either a shutdown signal (sets `shutdown = true`) or post-handshake
/// noise; `Body::Event` envelopes flow into the Lua reducer via
/// `dispatch_envelope_body`. Returns whether this envelope is a bounded
/// resume-progress control point that should be painted during a replay
/// drain instead of being coalesced into its terminal state.
fn process_envelope(engine: &mut Engine, env: Envelope, shutdown: &mut bool) -> bool {
    match env.body {
        Body::System(SystemBody::Shutdown { .. }) => {
            *shutdown = true;
            false
        }
        Body::System(_) => {
            tracing::debug!("post-handshake system message ignored");
            false
        }
        Body::Event(map) => {
            let kind = map.get("kind").and_then(|v| v.as_str()).unwrap_or("?");
            tracing::debug!(kind = kind, "dispatch envelope");
            if let Err(e) = engine.dispatch_envelope_from(&map, env.from.as_str()) {
                tracing::warn!(error = %e, kind = kind, "engine.dispatch_envelope_from");
            }
            matches!(kind, "sessions.replay.progress" | "sessions.resume_done")
        }
    }
}

#[cfg(test)]
mod terminal_pump_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const RESUME_SCENARIO: &str = r#"
        tui.start {
          initial_state = { progress = nil },
          view = function(s)
            return tui.text { content = s.progress or "ready" }
          end,
          update = function(msg, s)
            if msg.kind == "sessions.resume_loading" then
              return { progress = "loading session" }, {}
            elseif msg.kind == "sessions.replay.progress" then
              local percentage = msg.total > 0 and msg.replayed / msg.total * 100 or 0
              return { progress = string.format(
                "loading session bytes %d / %d · %.1f%%",
                msg.replayed, msg.total, percentage
              ) }, {}
            elseif msg.kind == "sessions.resume_done" then
              return { progress = nil }, {}
            end
            return s, {}
          end,
        }
    "#;

    fn event(body: &str) -> Envelope {
        Envelope::parse_line(&format!(
            r#"{{"type":"event","from":"sessions","ts":"2026-01-01T00:00:00Z","body":{body}}}"#
        ))
        .expect("event envelope")
    }

    #[test]
    fn replay_drain_paints_numeric_progress_before_resume_cleanup() {
        let mut engine = Engine::new(80, 24).expect("engine");
        engine.load_scenario(RESUME_SCENARIO).expect("scenario");
        let _ = engine.render_if_dirty().expect("initial render");
        let mut shutdown = false;
        let mut frames = Vec::new();
        let mut last_render = std::time::Instant::now();

        let envelopes = [
            event(r#"{"kind":"sessions.resume_loading","session_id":"resume-1"}"#),
            event(r#"{"kind":"chat.message.append","text":"one"}"#),
            event(r#"{"kind":"chat.message.append","text":"two"}"#),
            event(
                r#"{"kind":"sessions.replay.progress","session_id":"resume-1","replayed":64,"total":200}"#,
            ),
            event(r#"{"kind":"chat.message.append","text":"three"}"#),
            event(r#"{"kind":"sessions.resume_done","session_id":"resume-1","replayed":200}"#),
        ];

        for envelope in envelopes {
            if process_envelope(&mut engine, envelope, &mut shutdown) {
                paint(&mut engine, &mut frames, &mut last_render).expect("intermediate paint");
            }
        }

        let rendered = String::from_utf8(frames).expect("rendered ANSI is UTF-8");
        assert!(
            rendered.contains("loading session bytes 64 / 200") && rendered.contains("32.0%"),
            "labeled byte progress must reach the terminal during one replay drain: {rendered:?}"
        );
        assert!(
            !shutdown,
            "the replay batch must not be mistaken for shutdown"
        );
    }
}
