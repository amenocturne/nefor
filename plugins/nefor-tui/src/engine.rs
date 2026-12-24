//! The state of the screen: the mounted view, what the person does to it, and
//! the frame it draws. It touches no terminal: events go in, and bytes to
//! write and messages for the config come out.

mod pointer;
pub mod selection;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::desc::{WidgetDescription, WrapMode};
use crate::error::TuiError;
use crate::find::{
    find_focused_path, find_path, find_scrollable_by_key, find_widget_by_key, instance_at_path,
};
use crate::input_protocol::{Input, ScrollPosition, WidgetInput};
use crate::instance::{InstanceState, WidgetInstance};
use crate::key::KeyMessage;
use crate::reconciler::{mount, reconcile};
use crate::render::Renderer;
use crate::view_protocol::{AppendError, ScrollCommand, ViewUpdate, WidgetKey};
use crate::widgets::animation::{advance, is_running};
use crate::widgets::text_input::keys::{route_key, route_paste, RouteDecision};
use selection::AutoScrollDirection;

pub struct Engine {
    pending_link: Option<Arc<str>>,
    root: Option<WidgetInstance>,
    frontend_error: Option<WidgetInstance>,
    renderer: Renderer,
    needs_render: bool,
    /// Origin of the engine's monotonic clock. Each frame the engine
    /// computes `now_ms = (Instant::now() - clock_origin).as_millis()`
    /// and installs that into the thread-local before drawing. Tests
    /// can advance the clock with [`Engine::advance_time`] to step the
    /// animation sampler deterministically.
    clock_origin: Instant,
    /// Synthetic offset added to the wall-clock-derived `now_ms`. Tests
    /// use [`Engine::advance_time`] to bump this; production code never
    /// touches it.
    clock_offset_ms: u64,
    inputs: Vec<Input>,
    /// Cell coordinates where the user pressed left-mouse-button down,
    /// initiating a selection drag. `None` when no drag is in progress.
    selection_start: Option<(u16, u16)>,
    /// `true` between `Down(left)` and the matching `Up(left)`. Drives
    /// the renderer's highlight pass and gates `Drag` updates.
    selecting: bool,
    /// Key of the scrollable that was under the cursor on the initial
    /// `Down(left)` of the in-flight selection. While the user drags
    /// past the top or bottom edge of that scrollable's painted rect,
    /// `handle_mouse` bumps its `scroll_y` so the selection can extend
    /// beyond the viewport (browser-style auto-scroll). `None` when no
    /// drag is in progress, when the click landed outside any scrollable,
    /// or when the scrollable has no `key` for re-resolution on the next
    /// reconcile.
    selection_scroll_key: Option<String>,
    /// Painted rect of the captured scrollable at click time. Stable
    /// across drag because the scrollable's screen position doesn't
    /// shift while the user drags inside it. Used at copy time to map
    /// screen-cursor coords back to content-buffer coords.
    selection_scroll_rect: Option<crate::layout::Rect>,
    /// Selection anchor in *content* coords of the captured scrollable —
    /// `(col_in_content, row_in_content)` where `row_in_content =
    /// scroll_y_at_click + (click_y - rect.row)` and `col_in_content =
    /// click_x - rect.col`. Stable across auto-scroll: `row_in_content`
    /// names a transcript line, not a screen row, so further scrolling
    /// doesn't drift it. `None` when no scrollable was captured (click
    /// landed outside) — the legacy screen-coord copy path then handles
    /// extraction.
    selection_anchor_in_content: Option<(u16, u16)>,
    /// Selection drag end in *content* coords of the captured scrollable.
    /// Re-derived on every `Drag` from the current `scroll_y` (which the
    /// auto-scroll path may have mutated mid-drag) and the cursor's
    /// screen y, clamped to the scrollable's painted rect. Pairs with
    /// `selection_anchor_in_content` to drive the copy path.
    selection_drag_in_content: Option<(u16, u16)>,
    /// Continuous-tick auto-scroll direction. Set when a `Drag` event
    /// lands inside the captured scrollable's edge zone (or past it),
    /// cleared when a subsequent `Drag` lands inside the viewport away
    /// from the edge or when the selection ends. While set, every
    /// animation tick that's at least `DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS`
    /// past the previous tick advances `scroll_y` by one row in this
    /// direction — so a motionless cursor sitting past the edge keeps
    /// scrolling instead of stalling on the first `Drag` event (terminals
    /// emit `Drag` only on cursor motion).
    selection_auto_scroll_latch: Option<AutoScrollDirection>,
    /// Last `(x, y)` cell the cursor passed over while dragging. Read by
    /// the latched-tick path to re-resolve the drag's content-coord
    /// against the freshly-bumped `scroll_y` — content under a fixed
    /// cursor advances naturally as scroll continues.
    last_drag_screen_pos: Option<(u16, u16)>,
    /// Wall-clock ms of the last latched auto-scroll tick (per
    /// [`Engine::now_ms`]). Sub-tick gate: the animation tick fires at
    /// 60Hz but we advance scroll only every
    /// `DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS` ms so the speed feels
    /// controllable.
    last_auto_scroll_tick_ms: u64,
}

impl Engine {
    pub fn new(width: u16, height: u16) -> Self {
        let mut engine = Self {
            pending_link: None,
            root: None,
            frontend_error: None,
            renderer: Renderer::new(width, height),
            needs_render: false,
            clock_origin: Instant::now(),
            clock_offset_ms: 0,
            inputs: Vec::new(),
            selection_start: None,
            selecting: false,
            selection_scroll_key: None,
            selection_scroll_rect: None,
            selection_anchor_in_content: None,
            selection_drag_in_content: None,
            selection_auto_scroll_latch: None,
            last_drag_screen_pos: None,
            last_auto_scroll_tick_ms: 0,
        };
        engine.handle_resize(width, height);
        engine
    }

    /// Current frame-clock value in milliseconds. Combines the engine's
    /// monotonic origin with the synthetic offset that tests can bump.
    fn now_ms(&self) -> u64 {
        let real = self.clock_origin.elapsed().as_millis() as u64;
        real.saturating_add(self.clock_offset_ms)
    }

    /// Test-only API: advance the engine's frame clock by `delta`. The
    /// animation sampler reads from this clock, so test scenarios can
    /// step animations deterministically without sleeping.
    pub fn advance_time(&mut self, delta: Duration) {
        self.clock_offset_ms = self
            .clock_offset_ms
            .saturating_add(delta.as_millis() as u64);
        // Time advancing is a render trigger — animations may need a
        // fresh frame. The render loop is the actual cadence; here we
        // just mark dirty so the next `render_if_dirty` runs.
        self.needs_render = true;
    }

    /// Redraw if time has moved a mounted animation to another frame.
    pub fn advance_animations(&mut self) {
        let now = self.now_ms();
        if let Some(root) = &mut self.root {
            self.needs_render |= advance(root, now);
        }
    }

    /// Whether the main loop has to wake up on its own: an animation or a
    /// drag past an edge is running, or a change waits for its frame.
    pub fn wants_tick(&self) -> bool {
        self.needs_render
            || self.has_drag_auto_scroll_latch()
            || (self.root.as_ref()).is_some_and(|root| is_running(root, self.now_ms()))
    }

    pub fn update_view(&mut self, update: ViewUpdate) -> Result<(), TuiError> {
        match update {
            ViewUpdate::View { root, .. } => {
                self.root = Some(reconcile(self.root.take(), *root));
                let root = self.root.as_ref();
                if root.is_some_and(|root| find_path(root, &is_missing).is_some()) {
                    return Err(TuiError::InvalidDesc(
                        "the view keeps a child that is not on screen".into(),
                    ));
                }
            }
            ViewUpdate::Append { key, text } => {
                append(self.root.as_mut(), key, &text)?;
            }
        }
        self.needs_render = true;
        Ok(())
    }

    pub fn handle_key(&mut self, key: KeyMessage) {
        self.pending_link = None;
        let decision = self
            .root
            .as_mut()
            .map_or(RouteDecision::Bubble, |root| route_key(root, &key));
        if decision == RouteDecision::Bubble {
            self.inputs.push(Input::Key(key));
        } else {
            self.handle_edit(decision);
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(root) = self.root.as_mut() {
            let decision = route_paste(root, text);
            self.handle_edit(decision);
        }
    }

    fn handle_edit(&mut self, decision: RouteDecision) {
        match decision {
            RouteDecision::Bubble => return,
            RouteDecision::Handled => {}
            RouteDecision::Changed {
                target_key,
                on_change,
                value,
            } => self.inputs.push(
                WidgetInput::Change {
                    target_key: target_key.into(),
                    action: on_change,
                    value,
                }
                .into(),
            ),
            RouteDecision::Submitted {
                target_key,
                on_submit,
                value,
            } => self.inputs.push(
                WidgetInput::Submit {
                    target_key: target_key.into(),
                    action: on_submit,
                    value,
                }
                .into(),
            ),
        }
        self.needs_render = true;
    }

    pub fn set_value(
        &mut self,
        key: &str,
        value: &str,
        expected: Option<&str>,
    ) -> Result<(), TuiError> {
        let target = self.root.as_mut().and_then(|root| {
            let path = find_widget_by_key(root, key)?;
            instance_at_path(root, &path)
        });
        let Some(InstanceState::TextInput(state)) = target.map(|widget| &mut widget.state) else {
            return Err(TuiError::InvalidDesc(format!(
                "no text input with key {key:?}"
            )));
        };
        if expected.is_none_or(|expected| state.last_value == expected) {
            state.replace_value(value);
            self.needs_render = true;
        }
        Ok(())
    }

    pub fn has_focused_text_input(&self) -> bool {
        self.root.as_ref().and_then(find_focused_path).is_some()
    }

    pub fn take_inputs(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.inputs)
    }

    pub fn apply_scroll_command(&mut self, cmd: ScrollCommand) -> Result<(), TuiError> {
        let key = cmd.key().clone();
        let target = self
            .root
            .as_mut()
            .and_then(|root| {
                let path = find_scrollable_by_key(root, &key.0)?;
                instance_at_path(root, &path)
            })
            .ok_or_else(|| TuiError::InvalidDesc(format!("no scrollable with key {:?}", key.0)))?;
        let action = scroll_action(target);
        let st = match &mut target.state {
            InstanceState::Scrollable(s) => s,
            _ => {
                return Err(TuiError::InvalidDesc(format!(
                    "tui.scroll_*: instance for key `{}` is not a scrollable",
                    key.0
                )));
            }
        };
        let prev = st.scroll_y;
        match cmd {
            ScrollCommand::To { y, .. } => st.scroll_to(y),
            ScrollCommand::By { delta, .. } => st.scroll_by(delta),
            ScrollCommand::IntoView { .. } => st.scroll_to(u16::MAX),
            ScrollCommand::Reveal { start, finish, .. } => st.reveal(start, finish),
        }
        if st.scroll_y != prev {
            self.inputs.push(
                WidgetInput::Scroll {
                    target_key: key,
                    action,
                    position: ScrollPosition::from(&*st),
                }
                .into(),
            );
        }
        self.needs_render = true;
        Ok(())
    }

    pub fn handle_resize(&mut self, width: u16, height: u16) {
        self.renderer.resize(width, height);
        self.inputs
            .push(WidgetInput::Resize { width, height }.into());
        self.needs_render |= self.root.is_some() || self.frontend_error.is_some();
    }

    /// Render if dirty. Returns the ANSI bytes; `None` means "no work".
    pub fn set_frontend_error(&mut self, message: Option<String>) {
        if let Some(message) = message {
            let message: String = message
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            self.frontend_error = Some(mount(WidgetDescription::Text {
                key: None,
                content: message,
                wrap: WrapMode::Word,
                style: None,
            }));
        } else {
            self.frontend_error = None;
        }
        self.needs_render = true;
    }

    pub fn render_if_dirty(&mut self) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.needs_render) {
            return None;
        }
        let now = self.now_ms();
        if let Some(root) = &mut self.root {
            advance(root, now);
        }
        let selection = self.current_selection();
        Some(self.renderer.render_with_overlay(
            self.root.as_mut(),
            selection,
            self.frontend_error.as_mut(),
        ))
    }

    /// Plain-text snapshot of the most recently rendered frame.
    ///
    /// Each row's cells concatenated, rows joined by `\n`. Empty cells
    /// render as a single space; trailing whitespace is preserved (so
    /// rows are exactly `width` columns wide). Style information is
    /// dropped.
    ///
    /// **Pre-condition:** at least one [`Engine::render_if_dirty`] call
    /// must have produced a frame. Before any render, the buffer is
    /// all-blank and you'll get a `width × height` rectangle of spaces.
    pub fn snapshot(&self) -> String {
        let frame = self.renderer.last_frame();
        let mut out = String::new();
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for cell in line {
                out.push(cell.ch);
            }
        }
        out
    }
}

fn append(
    root: Option<&mut WidgetInstance>,
    key: WidgetKey,
    text: &str,
) -> Result<(), AppendError> {
    fn find<'a>(
        inst: &'a mut WidgetInstance,
        key: &WidgetKey,
        found: &mut Vec<&'a mut WidgetInstance>,
    ) {
        if inst.text_mut().is_some() && inst.desc.user_key() == Some(&key.0) {
            found.push(inst);
            return;
        }
        for child in &mut inst.children {
            find(child, key, found);
        }
    }
    let mut found = Vec::new();
    if let Some(root) = root {
        find(root, &key, &mut found);
    }
    match &mut found[..] {
        [] => Err(AppendError::MissingTarget(key)),
        [target] => {
            target.text_sizes = [None; 2];
            if let Some(content) = target.text_mut() {
                content.push_str(text);
            }
            Ok(())
        }
        _ => Err(AppendError::AmbiguousTarget(key)),
    }
}

/// A kept child that had nothing to keep.
pub(crate) fn is_missing(inst: &WidgetInstance) -> bool {
    inst.desc == WidgetDescription::Kept
}

pub(crate) fn scroll_action(widget: &WidgetInstance) -> Option<String> {
    match &widget.desc {
        WidgetDescription::Scrollable { on_scroll, .. } => on_scroll.clone(),
        _ => None,
    }
}
