use crate::clipboard_image::{is_clipboard_image_paste_key, save_system_clipboard_image};
use crate::engine::Engine;
use crate::error::TuiError;
use crate::input::from_key_event;
use crate::mouse::from_crossterm as from_mouse_event;
use crossterm::event::Event;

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

#[path = "terminal_pump_tests.rs"]
mod terminal_pump_tests;
