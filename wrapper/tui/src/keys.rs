//! The names of keys, the same whatever terminal they come from.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

const CHORD: KeyModifiers = KeyModifiers::CONTROL
    .union(KeyModifiers::ALT)
    .union(KeyModifiers::SUPER);

/// Terminals disagree on whether a letter comes with shift applied or not.
pub(crate) fn with_shift_applied(key: KeyEvent) -> KeyEvent {
    let code = match key.code {
        KeyCode::Char(ch) if key.modifiers.contains(KeyModifiers::SHIFT) => {
            KeyCode::Char(ch.to_ascii_uppercase())
        }
        code => code,
    };
    KeyEvent { code, ..key }
}

/// The name a config binds: `key.a`, `key.A`, `key.ctrl_b`, `key.shift_tab`. A modifier alone
/// has none.
///
/// Terminals disagree on the case of the letter in a chord too, and caps lock changes it. It is
/// always lowercase here.
pub(crate) fn name(key: KeyEvent) -> Option<String> {
    let mut held = key.modifiers;
    let name = match key.code {
        // Most terminals have a code of its own for shift+tab.
        KeyCode::BackTab => {
            held |= KeyModifiers::SHIFT;
            "tab".to_owned()
        }
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(ch) if !held.intersects(CHORD) => {
            // The letter itself says that shift is held.
            held = KeyModifiers::NONE;
            ch.to_string()
        }
        KeyCode::Char(ch) => ch.to_ascii_lowercase().to_string(),
        KeyCode::F(number) => format!("f{number}"),
        code => name_of(code)?.to_owned(),
    };
    let mut kind = "key.".to_owned();
    for (modifier, prefix) in [
        (KeyModifiers::SHIFT, "shift_"),
        (KeyModifiers::CONTROL, "ctrl_"),
        (KeyModifiers::ALT, "alt_"),
        (KeyModifiers::SUPER, "super_"),
    ] {
        if held.contains(modifier) {
            kind.push_str(prefix);
        }
    }
    Some(kind + &name)
}

fn name_of(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::Enter => "enter",
        KeyCode::Tab => "tab",
        KeyCode::Backspace => "backspace",
        KeyCode::Esc => "escape",
        KeyCode::Left => "left",
        KeyCode::Right => "right",
        KeyCode::Up => "up",
        KeyCode::Down => "down",
        KeyCode::Home => "home",
        KeyCode::End => "end",
        KeyCode::PageUp => "pageup",
        KeyCode::PageDown => "pagedown",
        KeyCode::Delete => "delete",
        KeyCode::Insert => "insert",
        _ => return None,
    })
}
