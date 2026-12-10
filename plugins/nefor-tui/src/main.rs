use std::io::Write as _;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use tokio::{sync::mpsc, time::interval};

use editor_sync::{EditorSync, InputFrame};
use nefor_tui::clipboard_image::{is_clipboard_image_paste_key, save_system_clipboard_image};
use nefor_tui::engine::Engine;
use nefor_tui::error::TuiError;
use nefor_tui::input::from_key_event;
use nefor_tui::mouse::from_crossterm as from_mouse_event;
use nefor_tui::tty::{open_tty, RawModeGuard};
use nefor_tui::view_protocol::{DisplayCommand, DisplayFrame};

mod editor_sync;
mod private_channel;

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

#[tokio::main]
async fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("-h" | "--help") => {
            println!("Usage: nefor-tui (JSON Lines on stdin/stdout; terminal I/O on /dev/tty)");
            return ExitCode::SUCCESS;
        }
        Some(arg) => {
            eprintln!("nefor-tui: unknown argument `{arg}` (use --help for usage)");
            return ExitCode::from(2);
        }
    }
    init_tracing();
    match private_channel::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nefor-tui: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_terminal(
    out: mpsc::Sender<InputFrame>,
    mut incoming: mpsc::Receiver<Result<DisplayFrame, TuiError>>,
) -> Result<(), TuiError> {
    let mut tty = open_tty()?;
    let _guard = RawModeGuard::enter(open_tty()?)?;
    let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut engine = Engine::new(width, height);
    let mut editor = EditorSync::default();
    let mut events = EventStream::new();
    let mut tick = interval(Duration::from_millis(16));
    let mut last_render = Instant::now();
    send_input(&mut engine, &mut editor, &out).await?;
    loop {
        tokio::select! {
            frame = incoming.recv() => {
                let Some(frame) = frame else {
                    paint(&mut engine, &mut tty, &mut last_render)?;
                    break;
                };
                match frame {
                    Ok(frame) => {
                        if !apply_frame(&mut engine, &mut editor, &mut tty, &mut last_render, frame)? {
                            break;
                        }
                    }
                    Err(TuiError::Json(error)) => tracing::warn!(%error, "invalid display frame"),
                    Err(error) => return Err(error),
                }
            }
            // Let the actor settle keys that can change the next edit target.
            event = events.next(), if !editor.awaiting_input() => {
                let Some(event) = event else { break };
                pump_terminal_events(&mut engine, &mut tty, &mut last_render, [event])?;
            }
            _ = tick.tick() => {
                if engine.has_active_animations() {
                    engine.mark_animation_tick();
                }
                if engine.has_drag_auto_scroll_latch() {
                    engine.drive_drag_auto_scroll_tick();
                }
            }
        }
        send_input(&mut engine, &mut editor, &out).await?;
        if last_render.elapsed() >= Duration::from_millis(8) {
            paint(&mut engine, &mut tty, &mut last_render)?;
        }
    }
    let _ = tty.write_all(b"\x1b[0m");
    let _ = tty.flush();
    Ok(())
}

async fn send_input(
    engine: &mut Engine,
    editor: &mut EditorSync,
    out: &mpsc::Sender<InputFrame>,
) -> Result<(), TuiError> {
    for input in engine.take_inputs() {
        out.send(editor.capture(input))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
    }
    Ok(())
}

fn apply_frame(
    engine: &mut Engine,
    editor: &mut EditorSync,
    tty: &mut impl std::io::Write,
    last_render: &mut Instant,
    mut frame: DisplayFrame,
) -> Result<bool, TuiError> {
    editor.prepare(&mut frame);
    let result = match frame {
        DisplayFrame::View(update) => engine.update_view(update),
        DisplayFrame::Scroll(command) => {
            // Scroll offsets are clamped against the layout of the latest view.
            paint(engine, tty, last_render)?;
            engine.apply_scroll_command(command)
        }
        DisplayFrame::Command(DisplayCommand::InputAck { .. }) => Ok(()),
        DisplayFrame::Command(DisplayCommand::ReportSize) => {
            engine.report_size();
            Ok(())
        }
        DisplayFrame::Command(DisplayCommand::Close) => return Ok(false),
        DisplayFrame::Command(DisplayCommand::Copy { text }) => {
            if let Err(error) =
                arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text))
            {
                tracing::warn!(%error, "clipboard copy failed");
            }
            Ok(())
        }
    };
    if let Err(error) = result {
        tracing::warn!(%error, "display update rejected");
    }
    Ok(true)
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
                engine.handle_resize(w, h);
                None
            }
            Err(e) => {
                tracing::warn!(error = %e, "crossterm event error");
                None
            }
            _ => None,
        };
        let Some(action) = action else { continue };

        // Hit-test only after any pending display update reaches the terminal.
        paint(engine, tty, last_render)?;
        match action {
            Action::Key(key) => {
                if is_clipboard_image_paste_key(&key) && engine.has_focused_text_input() {
                    match save_system_clipboard_image() {
                        Ok(Some(path)) => {
                            engine.handle_paste(&path.to_string_lossy());
                            continue;
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!(error = %e, "clipboard image paste failed"),
                    }
                }
                engine.handle_key(key);
            }
            Action::Mouse(mouse) => engine.handle_mouse(mouse),
            Action::Paste(text) => engine.handle_paste(&text),
        }
    }
    Ok(())
}

fn paint(
    engine: &mut Engine,
    tty: &mut impl std::io::Write,
    last_render: &mut std::time::Instant,
) -> Result<(), TuiError> {
    if let Some(bytes) = engine.render_if_dirty() {
        tty.write_all(&bytes)?;
        tty.flush()?;
        *last_render = std::time::Instant::now();
    }
    Ok(())
}

#[cfg(test)]
mod terminal_pump_tests;
