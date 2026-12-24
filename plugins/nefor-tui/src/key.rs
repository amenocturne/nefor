//! Key presses, with the same names whatever terminal they come from.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMessage {
    /// A character, or a name such as `enter`, `f1` or `space`.
    pub name: String,
    /// Always in the order shift, ctrl, alt, super.
    pub mods: Vec<&'static str>,
}

impl KeyMessage {
    /// The name a config binds: `key.a`, `key.A`, `key.ctrl_b`,
    /// `key.shift_tab`.
    ///
    /// Terminals disagree on the case of the letter in a chord, and caps lock
    /// changes it too. It is always lowercase here; `mods` tells about shift.
    pub fn kind(&self) -> String {
        let is_character = self.name.chars().count() == 1;
        if is_character && self.mods == ["shift"] {
            return format!("key.{}", self.name);
        }
        let is_chord = self.mods.iter().any(|modifier| *modifier != "shift");
        let name = match is_character && is_chord {
            true => self.name.to_ascii_lowercase(),
            false => self.name.clone(),
        };
        let mods = self.mods.iter().map(|modifier| format!("{modifier}_"));
        format!("key.{}{name}", mods.collect::<String>())
    }
}

/// The names of held modifiers.
pub(crate) fn mods(held: KeyModifiers) -> Vec<&'static str> {
    let names = [
        (KeyModifiers::SHIFT, "shift"),
        (KeyModifiers::CONTROL, "ctrl"),
        (KeyModifiers::ALT, "alt"),
        (KeyModifiers::SUPER, "super"),
    ];
    let names = names.into_iter().filter(|(key, _)| held.contains(*key));
    names.map(|(_, name)| name).collect()
}

/// `None` for the release of a key and for a modifier alone.
pub fn from_key_event(event: &KeyEvent) -> Option<KeyMessage> {
    if event.kind != KeyEventKind::Press {
        return None;
    }
    let name = match event.code {
        KeyCode::Char(' ') => "space".to_owned(),
        // Some terminals leave it to us to apply shift.
        KeyCode::Char(ch) if event.modifiers.contains(KeyModifiers::SHIFT) => {
            ch.to_ascii_uppercase().to_string()
        }
        KeyCode::Char(ch) => ch.to_string(),
        KeyCode::F(number) => format!("f{number}"),
        code => name_of(code)?.to_owned(),
    };
    let mods = mods(event.modifiers);
    Some(KeyMessage { name, mods })
}

fn name_of(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::Enter => "enter",
        KeyCode::Tab => "tab",
        KeyCode::BackTab => "backtab",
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
        KeyCode::Null => "null",
        KeyCode::CapsLock => "capslock",
        KeyCode::ScrollLock => "scrolllock",
        KeyCode::NumLock => "numlock",
        KeyCode::PrintScreen => "printscreen",
        KeyCode::Pause => "pause",
        KeyCode::Menu => "menu",
        KeyCode::KeypadBegin => "keypad_begin",
        KeyCode::Char(_) | KeyCode::F(_) | KeyCode::Media(_) | KeyCode::Modifier(_) => return None,
    })
}
