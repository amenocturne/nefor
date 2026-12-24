//! Terminal mouse events, as the engine takes them.

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseMessage {
    pub kind: MouseKind,
    pub x: u16,
    pub y: u16,
    pub button: Option<&'static str>,
    pub mods: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    Click,
    Wheel,
    Drag,
    Up,
}

pub fn from_crossterm(evt: &MouseEvent) -> Option<MouseMessage> {
    let mods = mods_of(evt.modifiers);
    let (kind, button): (MouseKind, Option<&'static str>) = match evt.kind {
        MouseEventKind::Down(b) => (MouseKind::Click, Some(button_name(b))),
        MouseEventKind::ScrollUp => (MouseKind::Wheel, Some("up")),
        MouseEventKind::ScrollDown => (MouseKind::Wheel, Some("down")),
        MouseEventKind::Drag(b @ MouseButton::Left) => (MouseKind::Drag, Some(button_name(b))),
        MouseEventKind::Up(b) => (MouseKind::Up, Some(button_name(b))),
        _ => return None,
    };
    Some(MouseMessage {
        kind,
        x: evt.column,
        y: evt.row,
        button,
        mods,
    })
}

fn button_name(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

fn mods_of(m: KeyModifiers) -> Vec<&'static str> {
    let mut out = Vec::new();
    if m.contains(KeyModifiers::SHIFT) {
        out.push("shift");
    }
    if m.contains(KeyModifiers::CONTROL) {
        out.push("ctrl");
    }
    if m.contains(KeyModifiers::ALT) {
        out.push("alt");
    }
    if m.contains(KeyModifiers::SUPER) {
        out.push("super");
    }
    out
}

#[cfg(test)]
mod tests;
