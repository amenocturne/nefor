//! What a click, a drag, a release and the wheel do.

use std::sync::Arc;

use super::{scroll_action, Engine};
use crate::desc::WidgetDescription;
use crate::find::{find_at, find_at_mut};
use crate::input_protocol::{MouseInput, ScrollPosition, WidgetInput};
use crate::instance::{InstanceState, WidgetInstance};
use crate::mouse::{MouseKind, MouseMessage};
use crate::view_protocol::WidgetKey;
use crate::widgets::scrollable::WHEEL_STEP_ROWS;
use crate::widgets::text_input::draw::{look_around, Lines};

/// What the wheel has scrolled: its key, the action for the config, and where
/// it is now.
type Scrolled = (Option<WidgetKey>, Option<String>, ScrollPosition);

impl Engine {
    pub fn handle_mouse(&mut self, evt: MouseMessage) {
        let pointer = (evt.x, evt.y);
        let is_left = evt.button == Some("left");
        let link = self.clicked_link(&evt);
        let root = self.root.as_ref();
        let target = root
            .and_then(|root| find_at(root, pointer, &|inst| inst.desc.user_key().is_some()))
            .and_then(|widget| widget.desc.user_key())
            .map(|key| key.to_owned().into());
        let input = match evt.kind {
            MouseKind::Drag => return self.drag_selection(pointer),
            MouseKind::Wheel => {
                let (target, action, position) = match self.scroll_by_wheel(&evt) {
                    Some((key, action, position)) => (key, action, Some(position)),
                    None => (target, None, None),
                };
                WidgetInput::Wheel {
                    mouse: MouseInput::new(evt, target),
                    action,
                    position,
                }
            }
            MouseKind::Click => {
                if is_left {
                    self.start_selection(pointer);
                }
                WidgetInput::Click(MouseInput::new(evt, target))
            }
            MouseKind::Up => WidgetInput::Release {
                selected_text: is_left.then(|| self.finish_selection(pointer)).flatten(),
                mouse: MouseInput::new(evt, target),
                link: link.map(|link| link.to_string()),
            },
        };
        self.inputs.push(input.into());
    }

    /// The link that a release follows: the button went down on it too, and
    /// was not dragged.
    fn clicked_link(&mut self, evt: &MouseMessage) -> Option<Arc<str>> {
        let pressed = self.pressed_link.take();
        if evt.button != Some("left") || !evt.mods.is_empty() {
            return None;
        }
        let link = self.renderer.link_at(evt.x, evt.y);
        match evt.kind {
            MouseKind::Up => link.filter(|link| Some(link) == pressed.as_ref()),
            MouseKind::Click => {
                self.pressed_link = link;
                None
            }
            _ => None,
        }
    }

    /// Scroll the focused prompt under the pointer, or else the innermost list.
    fn scroll_by_wheel(&mut self, evt: &MouseMessage) -> Option<Scrolled> {
        let rows = match evt.button {
            Some("up") => -i32::from(WHEEL_STEP_ROWS),
            Some("down") => i32::from(WHEEL_STEP_ROWS),
            _ => return None,
        };
        let pointer = (evt.x, evt.y);
        let root = self.root.as_mut()?;
        if let Some(prompt) = find_at_mut(root, pointer, &takes_wheel) {
            let key = prompt.desc.user_key().map(|key| key.to_owned().into());
            let (
                WidgetDescription::TextInput {
                    min_lines,
                    max_lines,
                    ..
                },
                InstanceState::TextInput(state),
            ) = (&prompt.desc, &mut prompt.state)
            else {
                return None;
            };
            let before = state.scroll_y;
            let (min, max) = (*min_lines, *max_lines);
            let position = look_around(state, Lines { min, max }, rows);
            self.needs_render |= state.scroll_y != before;
            return Some((key, None, position));
        }
        let list = find_at_mut(root, pointer, &|inst| {
            matches!(inst.state, InstanceState::Scrollable(_))
        })?;
        let action = scroll_action(list);
        let key = list.desc.user_key().map(|key| key.to_owned().into());
        let InstanceState::Scrollable(state) = &mut list.state else {
            return None;
        };
        let before = state.scroll_y;
        state.scroll_by(rows);
        self.needs_render |= state.scroll_y != before;
        Some((key, action, ScrollPosition::from(&*state)))
    }
}

/// A prompt that can have more rows than it shows, and is in use.
fn takes_wheel(inst: &WidgetInstance) -> bool {
    match inst.desc {
        WidgetDescription::TextInput {
            focused, max_lines, ..
        } => focused && max_lines > 1,
        _ => false,
    }
}
