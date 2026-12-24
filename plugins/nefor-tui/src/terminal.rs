use std::io::Write as _;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use tokio::{
    sync::mpsc,
    time::{interval, MissedTickBehavior},
};

use crate::clipboard_image::{is_clipboard_image_paste_key, save_system_clipboard_image};
use crate::engine::Engine;
use crate::error::TuiError;
use crate::input::from_key_event;
use crate::input_protocol::Input;
use crate::mouse::from_crossterm as from_mouse_event;
use crate::tty::{open_tty, RawModeGuard};
use crate::view_protocol::{DisplayCommand, DisplayFrame};

/// Keep both channels across sessions. Drop the display sender and await
/// this task to restore the terminal on shutdown.
pub async fn run(
    out: mpsc::UnboundedSender<Input>,
    mut incoming: mpsc::UnboundedReceiver<serde_json::Value>,
) -> Result<(), TuiError> {
    let mut tty = open_tty()?;
    let guard = RawModeGuard::enter(open_tty()?)?;
    let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut engine = Engine::new(width, height);
    let mut events = EventStream::new();
    let mut tick = interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_render = Instant::now();
    send_input(&mut engine, &out)?;
    let mut last_words = None;
    loop {
        tokio::select! {
            frame = incoming.recv() => {
                let Some(frame) = frame else {
                    paint(&mut engine, &mut tty, &mut last_render)?;
                    break;
                };
                if let ControlFlow::Break(message) =
                    apply_frame(&mut engine, &mut tty, &mut last_render, frame)?
                {
                    last_words = message;
                    break;
                }
            }
            event = events.next() => {
                let Some(event) = event else { break };
                pump_terminal_events(&mut engine, &mut tty, &mut last_render, [event])?;
            }
            _ = tick.tick(), if engine.wants_tick() => {
                engine.advance_animations();
                if engine.has_drag_auto_scroll_latch() {
                    engine.drive_drag_auto_scroll_tick();
                }
            }
        }
        send_input(&mut engine, &out)?;
        if last_render.elapsed() >= Duration::from_millis(8) {
            paint(&mut engine, &mut tty, &mut last_render)?;
        }
    }
    let _ = tty.write_all(b"\x1b[0m");
    let _ = tty.flush();
    drop(guard);
    if let Some(message) = last_words {
        eprintln!("nefor: {message}");
    }
    Ok(())
}

fn send_input(engine: &mut Engine, out: &mpsc::UnboundedSender<Input>) -> Result<(), TuiError> {
    for input in engine.take_inputs() {
        out.send(input)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
    }
    Ok(())
}

fn apply_frame(
    engine: &mut Engine,
    tty: &mut impl std::io::Write,
    last_render: &mut Instant,
    frame: serde_json::Value,
) -> Result<ControlFlow<Option<String>>, TuiError> {
    // A view holds only what changed, so after a rejected one the screen stays
    // wrong until the next session. Say so on it.
    let frame = match serde_json::from_value(frame) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::warn!(%error, "invalid display frame");
            engine.set_frontend_error(Some(format!("invalid display frame: {error}")));
            return Ok(ControlFlow::Continue(()));
        }
    };
    let result = match frame {
        DisplayFrame::View(update) => {
            let result = engine.update_view(update);
            if let Err(error) = &result {
                engine.set_frontend_error(Some(format!("display update rejected: {error}")));
            }
            result
        }
        DisplayFrame::Scroll(command) => {
            // Scroll offsets are clamped against the layout of the latest view.
            paint(engine, tty, last_render)?;
            engine.apply_scroll_command(command)
        }
        DisplayFrame::Command(DisplayCommand::FrontendError { message }) => {
            engine.set_frontend_error(message);
            Ok(())
        }
        DisplayFrame::Command(DisplayCommand::SetValue {
            key,
            value,
            expected,
        }) => engine.set_value(&key.0, &value, expected.as_deref()),
        DisplayFrame::Command(DisplayCommand::Close { message }) => {
            return Ok(ControlFlow::Break(message))
        }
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
    Ok(ControlFlow::Continue(()))
}

fn pump_terminal_events(
    engine: &mut Engine,
    tty: &mut impl std::io::Write,
    last_render: &mut std::time::Instant,
    events: impl IntoIterator<Item = std::io::Result<Event>>,
) -> Result<(), TuiError> {
    enum Action {
        Key(crate::input::KeyMessage),
        Mouse(crate::mouse::MouseMessage),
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
#[path = "terminal_pump_tests.rs"]
mod terminal_pump_tests;
