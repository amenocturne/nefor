//! Crossterm `KeyEvent` → `KeyMessage` translation.
//!
//! `KeyMessage` is the Rust-side struct the engine pushes through Lua's
//! `update(msg, state)`. Lua sees it as `{ kind = "key.<name>", mods = {...} }`.
//!
//! Pure-modifier presses are dropped (one logical key per message).
//! Release / repeat events are dropped — phase 1 honors press-only.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode};

/// One key press, normalized for engine dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMessage {
    /// Logical key name (e.g. `"a"`, `"enter"`, `"f1"`, `"space"`).
    pub name: String,
    /// Modifiers in stable order: shift, ctrl, alt, super.
    pub mods: Vec<&'static str>,
}

impl KeyMessage {
    /// Build the kind string Lua will see. Modifier-prefixed keys fold
    /// the modifier into the kind so user code can dispatch on a single
    /// stable string:
    ///
    /// - `"a"`         → `"key.a"`
    /// - `Ctrl+B`      → `"key.ctrl_b"`
    /// - `Alt+Right`   → `"key.alt_right"`
    /// - `Shift+Tab`   → `"key.shift_tab"`
    ///
    /// `mods` is also published on the table as a list, so handlers that
    /// want to dispatch generically (`key.<name>` + inspect `msg.mods`)
    /// can still do so. Plain printable + shift uppercases the name in
    /// `key_code_name` already, so we drop the `shift_` prefix when the
    /// only modifier is shift on a single printable to keep the existing
    /// `key.A` shape for typed capitals.
    ///
    /// **Ctrl/Alt + letter casing**: when a non-shift modifier (Ctrl,
    /// Alt, or Super) is held with a single ASCII letter, the casing is
    /// folded to lowercase. Different terminals and keyboard states
    /// (Caps Lock, Shift+Ctrl) report the same logical chord under
    /// different casings — `Ctrl+B`, `Ctrl+Shift+B`, and `Ctrl+B with
    /// Caps Lock on` would otherwise produce three distinct kinds and
    /// silently break the binding when only one of them is matched.
    /// Shift survives in `mods`, so handlers that genuinely need to
    /// distinguish `Ctrl+B` from `Ctrl+Shift+B` can still inspect it.
    pub fn kind(&self) -> String {
        let only_shift_on_printable = self.mods == ["shift"]
            && self.name.chars().count() == 1
            && self.name.chars().next().is_some_and(|c| !c.is_control());
        if only_shift_on_printable {
            return format!("key.{}", self.name);
        }
        let mut prefix = String::new();
        for m in &self.mods {
            prefix.push_str(m);
            prefix.push('_');
        }
        let name = if self
            .mods
            .iter()
            .any(|m| matches!(*m, "ctrl" | "alt" | "super"))
            && self.name.chars().count() == 1
        {
            self.name.to_ascii_lowercase()
        } else {
            self.name.clone()
        };
        format!("key.{}{}", prefix, name)
    }
}

/// Translate a crossterm key event into a [`KeyMessage`]. Returns `None`
/// for events that the engine does not forward (release, repeat, pure-
/// modifier presses).
pub fn from_key_event(evt: &KeyEvent) -> Option<KeyMessage> {
    if evt.kind != KeyEventKind::Press {
        return None;
    }
    let (name, shift_already_applied) = key_code_name(evt.code)?;

    let mut mods: Vec<&'static str> = Vec::new();
    if evt.modifiers.contains(KeyModifiers::SHIFT) {
        mods.push("shift");
    }
    if evt.modifiers.contains(KeyModifiers::CONTROL) {
        mods.push("ctrl");
    }
    if evt.modifiers.contains(KeyModifiers::ALT) {
        mods.push("alt");
    }
    if evt.modifiers.contains(KeyModifiers::SUPER) {
        mods.push("super");
    }

    let name = if !shift_already_applied && evt.modifiers.contains(KeyModifiers::SHIFT) {
        shift_letter(&name)
    } else {
        name
    };
    Some(KeyMessage { name, mods })
}

fn key_code_name(code: KeyCode) -> Option<(String, bool)> {
    let name = match code {
        KeyCode::Char(' ') => return Some(("space".to_string(), true)),
        KeyCode::Char(c) => {
            let s = c.to_string();
            let shift_applied = !c.is_ascii_lowercase();
            return Some((s, shift_applied));
        }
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
        KeyCode::F(n) => return Some((format!("f{n}"), true)),
        KeyCode::Null => "null",
        KeyCode::CapsLock => "capslock",
        KeyCode::ScrollLock => "scrolllock",
        KeyCode::NumLock => "numlock",
        KeyCode::PrintScreen => "printscreen",
        KeyCode::Pause => "pause",
        KeyCode::Menu => "menu",
        KeyCode::KeypadBegin => "keypad_begin",
        KeyCode::Media(_) => return None,
        KeyCode::Modifier(ModifierKeyCode::LeftShift)
        | KeyCode::Modifier(ModifierKeyCode::RightShift)
        | KeyCode::Modifier(ModifierKeyCode::LeftControl)
        | KeyCode::Modifier(ModifierKeyCode::RightControl)
        | KeyCode::Modifier(ModifierKeyCode::LeftAlt)
        | KeyCode::Modifier(ModifierKeyCode::RightAlt)
        | KeyCode::Modifier(ModifierKeyCode::LeftSuper)
        | KeyCode::Modifier(ModifierKeyCode::RightSuper)
        | KeyCode::Modifier(ModifierKeyCode::LeftHyper)
        | KeyCode::Modifier(ModifierKeyCode::RightHyper)
        | KeyCode::Modifier(ModifierKeyCode::LeftMeta)
        | KeyCode::Modifier(ModifierKeyCode::RightMeta)
        | KeyCode::Modifier(ModifierKeyCode::IsoLevel3Shift)
        | KeyCode::Modifier(ModifierKeyCode::IsoLevel5Shift) => return None,
    };
    Some((name.to_string(), true))
}

fn shift_letter(s: &str) -> String {
    if s.len() == 1 {
        let c = s.chars().next().unwrap_or(' ');
        if c.is_ascii_lowercase() {
            return c.to_ascii_uppercase().to_string();
        }
    }
    s.to_uppercase()
}

#[cfg(test)]
mod tests;
