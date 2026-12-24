//! What a click, a release, a drag and the wheel do.

use super::{scroll_action, Engine};
use crate::desc::WidgetDescription;
use crate::find::{
    find_focused_multiline_text_input_path, find_scrollable_path, hit_test, instance_at_path,
};
use crate::input_protocol::{MouseInput, ScrollPosition, WidgetInput};
use crate::instance::InstanceState;
use crate::mouse::{MouseKind, MouseMessage};
use crate::view_protocol::WidgetKey;
use crate::widgets::scrollable::{scroll_by_signed, WHEEL_STEP_ROWS};

impl Engine {
    pub fn handle_mouse(&mut self, evt: MouseMessage) {
        // Both endpoints must hit the same link without a drag or modifier.
        let link = match evt.kind {
            MouseKind::Up => self.pending_link.take().filter(|target| {
                evt.button == Some("left")
                    && evt.mods.is_empty()
                    && self.renderer.link_at(evt.x, evt.y).as_ref() == Some(target)
            }),
            MouseKind::Click if evt.button == Some("left") && evt.mods.is_empty() => {
                self.pending_link = self.renderer.link_at(evt.x, evt.y);
                None
            }
            _ => {
                self.pending_link = None;
                None
            }
        };
        let hit = self
            .reconciler
            .root
            .as_ref()
            .and_then(|root| hit_test(root, evt.x, evt.y));
        if evt.kind == MouseKind::Wheel {
            let scroll = self
                .try_wheel_text_input_scroll(&evt)
                .or_else(|| self.try_wheel_scroll(&evt));
            let (target_key, action, position) = match scroll {
                Some((key, action, position)) => (key, action, Some(position)),
                None => (hit.map(Into::into), None, None),
            };
            self.inputs.push(
                WidgetInput::Wheel {
                    mouse: MouseInput::new(evt, target_key),
                    action,
                    position,
                }
                .into(),
            );
            return;
        }

        match evt.kind {
            MouseKind::Click if evt.button == Some("left") => {
                // Always clear any prior selection state — even if this
                // click doesn't open a new selection, the previous one's
                // captured cell, rect, and content anchors must drop so
                // the next render paints a clean frame.
                self.selection_start = None;
                self.selecting = false;
                self.selection_scroll_key = None;
                self.selection_scroll_rect = None;
                self.selection_anchor_in_content = None;
                self.selection_drag_in_content = None;
                self.selection_auto_scroll_latch = None;
                self.last_drag_screen_pos = None;
                self.needs_render |= self.reconciler.root.is_some();
                if let Some((key, rect, anchor_content)) =
                    self.resolve_selectable_anchor_at_click(evt.x, evt.y)
                {
                    self.selection_start = Some((evt.x, evt.y));
                    self.selection_scroll_key = Some(key);
                    self.selection_scroll_rect = Some(rect);
                    self.selection_anchor_in_content = Some(anchor_content);
                    self.selection_drag_in_content = Some(anchor_content);
                }
            }
            MouseKind::Drag if self.selection_start.is_some() => {
                self.selecting = true;
                // Memorise the cursor's screen position so the
                // continuous-tick latch can re-resolve content-coord
                // against future `scroll_y` bumps while the cursor
                // sits motionless past the edge.
                self.last_drag_screen_pos = Some((evt.x, evt.y));
                self.auto_scroll_for_drag(evt.x, evt.y);
                // Update the content-coord drag end *after*
                // auto_scroll_for_drag so the captured scrollable's
                // current `scroll_y` reflects this drag's tick.
                // Otherwise the cursor-at-edge case would lag a row
                // behind the visible content.
                self.update_drag_in_content(evt.x, evt.y);
                self.needs_render = true;
            }
            MouseKind::Up => {
                let selected_text = if evt.button == Some("left") {
                    self.finalise_selection(evt.x, evt.y)
                } else {
                    None
                };
                self.inputs.push(
                    WidgetInput::Release {
                        mouse: MouseInput::new(evt, hit.map(Into::into)),
                        link: link.map(|link| link.as_str().to_owned()),
                        selected_text,
                    }
                    .into(),
                );
                return;
            }
            _ => {}
        }
        if evt.kind == MouseKind::Click {
            self.inputs
                .push(WidgetInput::Click(MouseInput::new(evt, hit.map(Into::into))).into());
        }
    }

    fn try_wheel_scroll(&mut self, evt: &MouseMessage) -> Option<WheelScroll> {
        let root = self.reconciler.root.as_mut()?;
        let path = find_scrollable_path(root, evt.x, evt.y)?;
        let target = instance_at_path(root, &path)?;
        let key = target.last_desc.user_key().map(|key| key.to_owned().into());
        let action = scroll_action(target);
        let InstanceState::Scrollable(state) = &mut target.state else {
            return None;
        };
        let prev = state.scroll_y;
        scroll_by_signed(state, wheel_delta(evt)?);
        self.needs_render |= state.scroll_y != prev;
        Some((key, action, ScrollPosition::from(&*state)))
    }

    /// Wheel-on-prompt: when a focused multi-line text_input lives under
    /// the cursor, bump its `scroll_y` by ±`WHEEL_STEP_ROWS` so the user
    /// can peek through the overflowed rows of a long buffer. Sets the
    /// `manual_scroll` latch so the next layout pass's `sync_multi_line_
    /// scroll_y` doesn't yank the viewport back to the cursor.
    ///
    fn try_wheel_text_input_scroll(&mut self, evt: &MouseMessage) -> Option<WheelScroll> {
        let delta_rows = wheel_delta(evt)?;
        let root = self.reconciler.root.as_mut()?;
        let path = find_focused_multiline_text_input_path(root, evt.x, evt.y)?;
        let target = instance_at_path(root, &path)?;
        let WidgetDescription::TextInput {
            key,
            min_lines,
            max_lines,
            ..
        } = &target.last_desc
        else {
            return None;
        };
        let InstanceState::TextInput(state) = &mut target.state else {
            return None;
        };
        let width = state.viewport_width;
        if width == 0 {
            return None;
        }
        let value = &state.last_value;
        let viewport_height = crate::widgets::text_input::draw::visible_line_count(
            value, *min_lines, *max_lines, width,
        );
        let scroll_y_max = (crate::widgets::text_input::rows::soft_wrapped_line_count(value, width)
            .min(usize::from(u16::MAX)) as u16)
            .saturating_sub(viewport_height);
        if scroll_y_max > 0 {
            let next =
                (i32::from(state.scroll_y) + delta_rows).clamp(0, i32::from(scroll_y_max)) as u16;
            self.needs_render |= next != state.scroll_y;
            state.scroll_y = next;
            state.manual_scroll = true;
        }
        Some((
            key.clone().map(Into::into),
            None,
            ScrollPosition {
                scroll_y: state.scroll_y,
                scroll_y_max,
                viewport_height,
            },
        ))
    }
}

type WheelScroll = (Option<WidgetKey>, Option<String>, ScrollPosition);

fn wheel_delta(evt: &MouseMessage) -> Option<i32> {
    match evt.button {
        Some("up") => Some(-i32::from(WHEEL_STEP_ROWS)),
        Some("down") => Some(i32::from(WHEEL_STEP_ROWS)),
        _ => None,
    }
}
