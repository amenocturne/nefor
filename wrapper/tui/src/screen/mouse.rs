//! What a click, a drag, a release and the wheel do.

use std::sync::Arc;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::Screen;
use crate::protocol::{Position, ToConfig};
use crate::widget::{Node, Widget};

/// How far one step of the wheel scrolls.
const WHEEL_ROWS: isize = 3;

impl Screen {
    pub(super) fn handle_mouse(&mut self, event: MouseEvent) {
        let pointer = (event.column.into(), event.row.into());
        let pressed_link = self.pressed_link.take();
        let input = match event.kind {
            MouseEventKind::Down(button) => {
                if button == MouseButton::Left {
                    self.start_selection(pointer);
                    self.pressed_link = self.link_under(event);
                }
                ToConfig::Click {}
            }
            MouseEventKind::Drag(MouseButton::Left) => return self.drag_selection(pointer),
            MouseEventKind::Up(MouseButton::Left) => {
                let link = self.link_under(event);
                // It is followed only if the button also went down on it.
                let link = link.filter(|link| Some(link) == pressed_link.as_ref());
                ToConfig::Release {
                    selected_text: self.finish_selection(pointer),
                    link: link.map(|link| link.to_string()),
                }
            }
            MouseEventKind::Up(_) => ToConfig::Release {
                selected_text: None,
                link: None,
            },
            MouseEventKind::ScrollUp => ToConfig::Wheel {
                position: self.turn_wheel(pointer, -WHEEL_ROWS),
            },
            MouseEventKind::ScrollDown => ToConfig::Wheel {
                position: self.turn_wheel(pointer, WHEEL_ROWS),
            },
            _ => return,
        };
        self.tell(&input);
    }

    /// With a modifier a click is not for the link.
    fn link_under(&self, event: MouseEvent) -> Option<Arc<String>> {
        let row = self.shown.as_ref()?.rows.get(usize::from(event.row))?;
        let link = row.get(usize::from(event.column))?.link.clone();
        link.filter(|_| event.modifiers.is_empty())
    }

    /// Scroll the focused text input under the pointer, or else the innermost list. Returns
    /// where the list is now.
    fn turn_wheel(&mut self, pointer: (usize, usize), rows: isize) -> Option<Position> {
        let is_list = |node: &Node| matches!(node.widget, Widget::Scrollable(_));
        let view = self.view.as_mut()?;
        let input = view.key_at(pointer, &Node::is_focused);
        let key = input.or_else(|| view.key_at(pointer, &is_list))?;
        match &mut view.named(&key)?.widget {
            Widget::TextInput(input) => {
                input.look_around(rows);
                self.is_changed = true;
                None
            }
            Widget::Scrollable(list) => {
                let before = list.state.first_row;
                list.state.scroll_by(rows);
                self.is_changed |= list.state.first_row != before;
                Some(list.position())
            }
            _ => None,
        }
    }
}
