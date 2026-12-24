//! Mouse events that mean something here. A pointer that only moves is none.

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use crate::key::mods;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseMessage {
    pub kind: MouseKind,
    pub x: u16,
    pub y: u16,
    /// For the wheel, its direction.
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

pub fn from_crossterm(event: &MouseEvent) -> Option<MouseMessage> {
    let (kind, button) = match event.kind {
        MouseEventKind::Down(button) => (MouseKind::Click, name_of(button)),
        MouseEventKind::Up(button) => (MouseKind::Up, name_of(button)),
        MouseEventKind::Drag(MouseButton::Left) => (MouseKind::Drag, "left"),
        MouseEventKind::ScrollUp => (MouseKind::Wheel, "up"),
        MouseEventKind::ScrollDown => (MouseKind::Wheel, "down"),
        _ => return None,
    };
    Some(MouseMessage {
        kind,
        x: event.column,
        y: event.row,
        button: Some(button),
        mods: mods(event.modifiers),
    })
}

fn name_of(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}
