//! Native terminal state: widget instances, input routing, and rendering.
//!
//! The binary's event loop drives this through `handle_key`,
//! `handle_resize`, and `render_if_dirty`. Integration tests drive the
//! same surface in-process (no spawned subprocess, no /dev/tty).

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::animation::sample as animation_sample;
use crate::desc::WidgetDescription;
use crate::error::TuiError;
use crate::input::KeyMessage;
use crate::input_protocol::{Input, MouseInput, ScrollPosition, WidgetInput};
use crate::input_router::{find_focused_path, route_key, route_paste, RouteDecision};
use crate::instance::{InstanceKind, InstanceState, WidgetInstance};
use crate::mouse::{
    find_focused_multiline_text_input_path, find_scrollable_path, find_selectable_path, hit_test,
    instance_at_path as mouse_instance_at_path, MouseKind, MouseMessage, SelectionRange,
};
use crate::reconciler::Reconciler;
use crate::render::{extract_selection_text, Renderer, SelectionHighlight};
use crate::scrollable::{
    reveal_range, scroll_by_signed, DRAG_AUTO_SCROLL_EDGE_ROWS, DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS,
    DRAG_AUTO_SCROLL_STEP, WHEEL_STEP_ROWS,
};
use crate::view_protocol::{append_to_instances, ScrollCommand, ViewUpdate};

thread_local! {
    /// Wall-clock value installed by the engine for the duration of a
    /// layout/paint pass. Used by the animation sampler to read "now"
    /// without threading the value through every layout call.
    static RENDER_TIME_MS: Cell<u64> = const { Cell::new(0) };
}

/// Read the current render-time-ms set by the engine. Returns `0`
/// outside of a layout/paint pass — animation primitives seen at that
/// point behave as if just mounted, which is harmless for unit tests
/// that bypass the engine.
pub fn current_render_time_ms() -> u64 {
    RENDER_TIME_MS.with(|c| c.get())
}

#[doc(hidden)]
pub fn install_render_time_ms(now_ms: u64) {
    RENDER_TIME_MS.with(|c| c.set(now_ms));
}

pub struct Engine {
    pending_link: Option<crate::link::LinkTarget>,
    reconciler: Reconciler,
    frontend_error: Reconciler,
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
    /// Most recent cell the cursor passed over while the button is held.
    /// Updated on every `Drag` event. Identical to `selection_start` on
    /// the initial `Down` so a click without movement still produces a
    /// (degenerate) one-cell selection range.
    selection_end: Option<(u16, u16)>,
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

/// Direction of the continuous auto-scroll latch. `Up` scrolls toward
/// the start of the content (decreases `scroll_y`); `Down` scrolls toward
/// the end (increases `scroll_y`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoScrollDirection {
    Up,
    Down,
}

impl Engine {
    pub fn new(width: u16, height: u16) -> Self {
        let mut engine = Self {
            pending_link: None,
            reconciler: Reconciler::new(),
            frontend_error: Reconciler::new(),
            renderer: Renderer::new(width, height),
            needs_render: false,
            clock_origin: Instant::now(),
            clock_offset_ms: 0,
            inputs: Vec::new(),
            selection_start: None,
            selection_end: None,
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
        self.needs_render |= self.any_animation(&|drawn, sample| drawn != Some(sample.frame_index));
    }

    fn any_animation(&self, test: &AnimationTest) -> bool {
        let root = self.reconciler.root.as_ref();
        root.is_some_and(|root| any_animation(root, self.now_ms(), test))
    }

    /// Whether the main loop has to wake up on its own: an animation or a
    /// drag past an edge is running, or a change waits for its frame.
    pub fn wants_tick(&self) -> bool {
        self.needs_render
            || self.has_drag_auto_scroll_latch()
            || self.any_animation(&|drawn, sample| {
                !sample.completed || drawn != Some(sample.frame_index)
            })
    }

    pub fn update_view(&mut self, update: ViewUpdate) -> Result<(), TuiError> {
        match update {
            ViewUpdate::View { root, .. } => {
                self.reconciler.reconcile(*root);
                let root = self.reconciler.root.as_ref();
                if root.is_some_and(|root| find_path(root, &is_missing).is_some()) {
                    return Err(TuiError::InvalidDesc(
                        "the view keeps a child that is not on screen".into(),
                    ));
                }
            }
            ViewUpdate::Append { key, text } => {
                append_to_instances(self.reconciler.root.as_mut(), key, &text)?;
            }
        }
        self.needs_render = true;
        Ok(())
    }

    pub fn handle_key(&mut self, key: KeyMessage) {
        self.pending_link = None;
        let decision = self
            .reconciler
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
        if let Some(root) = self.reconciler.root.as_mut() {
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
        let target = self.reconciler.root.as_mut().and_then(|root| {
            let path = find_widget_by_key(root, key)?;
            mouse_instance_at_path(root, &path)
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
        self.reconciler
            .root
            .as_ref()
            .and_then(find_focused_path)
            .is_some()
    }

    pub fn take_inputs(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.inputs)
    }

    pub fn apply_scroll_command(&mut self, cmd: ScrollCommand) -> Result<(), TuiError> {
        let key = cmd.key().clone();
        let target = self
            .reconciler
            .root
            .as_mut()
            .and_then(|root| {
                let path = find_scrollable_by_key(root, &key.0)?;
                mouse_instance_at_path(root, &path)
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
            ScrollCommand::To { y, .. } => {
                st.reveal_range = None;
                let max = st.scroll_y_max();
                st.scroll_y = y.min(max);
                // Mirror was_at_* so stick_to handling stays consistent
                // — a programmatic jump to the bottom should re-engage
                // stick_to=end.
                st.was_at_end = st.scroll_y == max;
                st.was_at_start = st.scroll_y == 0;
            }
            ScrollCommand::By { delta, .. } => {
                scroll_by_signed(st, delta);
                let max = st.scroll_y_max();
                st.was_at_end = st.scroll_y == max;
                st.was_at_start = st.scroll_y == 0;
            }
            ScrollCommand::IntoView { .. } => {
                st.reveal_range = None;
                st.scroll_y = st.scroll_y_max();
                st.was_at_end = true;
                st.was_at_start = st.scroll_y == 0;
            }
            ScrollCommand::Reveal { start, finish, .. } => {
                reveal_range(st, start, finish);
            }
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
        self.needs_render |= self.reconciler.root.is_some() || self.frontend_error.root.is_some();
    }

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
                self.selection_end = None;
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
                self.selection_end = Some((evt.x, evt.y));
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

    /// Currently-active selection highlight (if any). The renderer
    /// reads this on every paint pass: it walks the captured selectable
    /// widget's painted rect (the highlight's `clip`) and flips the
    /// reverse-video bit on cells whose content-coord position falls
    /// inside `[anchor, drag]` in line-flow order.
    ///
    /// Highlight bounds live in **content coords** of the captured
    /// widget, paired with the widget's current `scroll_y` so the
    /// renderer can resolve each visible screen cell back to its
    /// content-coord row. A row that scrolled past the viewport edge
    /// produces a fully-highlighted top visible row (matching the
    /// user's expectation of "rows above the cursor are fully
    /// selected") instead of the screen-coord shape that painted
    /// "anchor at row 0 (clamped), col preserved" — the half-selected
    /// look the user reported.
    fn current_selection(&self) -> Option<SelectionHighlight> {
        match (
            self.selecting,
            self.selection_scroll_rect,
            self.selection_anchor_in_content,
            self.selection_drag_in_content,
        ) {
            (true, Some(rect), Some(anchor), Some(drag)) => {
                let scroll_y = self.captured_widget_scroll_y().unwrap_or(0);
                Some(SelectionHighlight {
                    anchor,
                    drag,
                    clip: rect,
                    scroll_y,
                })
            }
            _ => None,
        }
    }

    /// Read the captured selectable widget's current `scroll_y` from the
    /// instance tree. `Some(0)` for non-scrollable selectables (which
    /// live by convention with content_row == screen_row relative to
    /// the rect's top-left); `None` only when the captured widget
    /// disappeared from the tree mid-drag. Resolves freshly on every
    /// frame so an auto-scroll bump between Drag and the next render
    /// shows up immediately.
    fn captured_widget_scroll_y(&self) -> Option<u16> {
        let key = self.selection_scroll_key.as_ref()?;
        let root = self.reconciler.root.as_ref()?;
        let path = find_widget_by_key(root, key)?;
        let mut cur = root;
        for &i in &path {
            cur = cur.children.get(i)?;
        }
        match &cur.state {
            InstanceState::Scrollable(s) => Some(s.scroll_y),
            _ => Some(0),
        }
    }

    /// Extract selection only from the widget that captured the drag.
    fn finalise_selection(&mut self, x: u16, y: u16) -> Option<String> {
        let was_selecting = self.selecting;
        let scroll_key_opt = self.selection_scroll_key.clone();
        let scroll_rect_opt = self.selection_scroll_rect;
        let anchor_content_opt = self.selection_anchor_in_content;
        // Refresh the drag content coord one last time at the release
        // position — the cursor may have moved between the most recent
        // `Drag` and this `Up` (terminals don't always emit a final
        // `Drag` immediately before `Up`).
        self.update_drag_in_content(x, y);
        let drag_content_opt = self.selection_drag_in_content;

        self.selection_start = None;
        self.selection_end = None;
        self.selecting = false;
        self.selection_scroll_key = None;
        self.selection_scroll_rect = None;
        self.selection_anchor_in_content = None;
        self.selection_drag_in_content = None;
        self.selection_auto_scroll_latch = None;
        self.last_drag_screen_pos = None;
        self.needs_render = true;

        if !was_selecting {
            return None;
        }
        self.extract_selection_from_selectable(
            scroll_key_opt.as_deref()?,
            scroll_rect_opt?,
            anchor_content_opt?,
            drag_content_opt?,
        )
    }

    /// Paint the captured selectable's content into a content-sized
    /// scratch frame buffer and extract the selection text using
    /// content-coords. Decoupling extraction from the live framebuffer
    /// is the core of the auto-scroll copy fix: scroll position no
    /// longer aliases the selection bounds.
    ///
    /// Two shapes:
    /// - **Scrollable** — paint the *child* into a scratch buffer at
    ///   `(content_w, content_h)` (the unbounded content size from the
    ///   last layout pass). Anchor + drag content coords already index
    ///   into that buffer.
    /// - **Non-scrollable** (sidebar Column, prompt TextInput) — paint
    ///   the captured widget itself into a scratch at `rect.width ×
    ///   rect.height`. Content-coord = screen-coord relative to the
    ///   rect's top-left, since there's no scrolled virtual content.
    ///
    /// Returns `None` when the captured widget is no longer in the
    /// tree or when its geometry is unusable (no render has fired
    /// yet). The caller drops the dispatch silently rather than
    /// synthesising a copy from a stale framebuffer.
    fn extract_selection_from_selectable(
        &mut self,
        key: &str,
        rect: crate::layout::Rect,
        anchor: (u16, u16),
        drag: (u16, u16),
    ) -> Option<String> {
        let root = self.reconciler.root.as_mut()?;
        let path = find_widget_by_key(root, key)?;
        let target = mouse_instance_at_path(root, &path)?;

        match &target.state {
            InstanceState::Scrollable(s) => {
                // Scrollable: paint the child into a content-sized scratch.
                let content_w = scrollable_content_width(target, rect);
                let content_h = s.content_height;
                if content_h == 0 || content_w == 0 {
                    return None;
                }
                let mut scratch = crate::render::FrameBuffer::new(content_w, content_h);
                if let Some(child) = target.children.first_mut() {
                    let child_rect = crate::layout::Rect {
                        row: 0,
                        col: 0,
                        width: content_w,
                        height: content_h,
                    };
                    crate::layout::paint(child, child_rect, &mut scratch);
                }
                let range = SelectionRange::normalised(anchor, drag);
                Some(extract_selection_text(&scratch, range))
            }
            _ => {
                // Non-scrollable selectable (Column, TextInput, ...): paint
                // the widget itself into a scratch at the captured rect's
                // size. No virtual content extent — content-coord directly
                // mirrors screen-coord relative to the rect's top-left.
                let content_w = rect.width;
                let content_h = rect.height;
                if content_w == 0 || content_h == 0 {
                    return None;
                }
                let mut scratch = crate::render::FrameBuffer::new(content_w, content_h);
                let local_rect = crate::layout::Rect {
                    row: 0,
                    col: 0,
                    width: content_w,
                    height: content_h,
                };
                crate::layout::paint(target, local_rect, &mut scratch);
                let range = SelectionRange::normalised(anchor, drag);
                Some(extract_selection_text(&scratch, range))
            }
        }
    }

    /// Walk the current tree for the deepest `selectable = true` widget
    /// under `(x, y)` and return `(key, painted_rect, anchor_in_content)`.
    /// `anchor_in_content` is `(col_in_content, row_in_content)` where
    /// `row_in_content = scroll_y_at_click + (y - rect.row)` (clamped
    /// to the rect's height) and `col_in_content = (x - rect.col)`
    /// clamped to the content width — i.e. the index into the
    /// scrollable's *content* scratch buffer that the click resolves
    /// to. Returns `None` when no selectable widget is under the cursor
    /// or when the deepest one has no `user_key`. Per the spec only
    /// keyed scrollables expose `selectable` (the desc parser rejects
    /// keyless scrollables), so the missing-key branch is defensive.
    fn resolve_selectable_anchor_at_click(
        &self,
        x: u16,
        y: u16,
    ) -> Option<(String, crate::layout::Rect, (u16, u16))> {
        let root = self.reconciler.root.as_ref()?;
        let path = find_selectable_path(root, x, y)?;
        let mut cur = root;
        for &i in &path {
            cur = cur.children.get(i)?;
        }
        let key = cur.last_desc.user_key()?.to_string();
        let rect = cur.layout.painted_rect?;
        // `selectable = true` widget under the cursor; for v1 only
        // scrollables expose the property, so the state-shape check
        // is a guarded extraction rather than a kind dispatch.
        let scroll_y = match &cur.state {
            InstanceState::Scrollable(s) => s.scroll_y,
            _ => 0,
        };
        let content_w = scrollable_content_width(cur, rect);
        Some((
            key,
            rect,
            screen_to_content(rect, content_w, scroll_y, x, y),
        ))
    }

    /// Auto-scroll the captured drag-origin scrollable when the cursor
    /// hovers near (or past) the edge of its painted rect. Standard
    /// editor / browser behaviour: dragging text past the viewport
    /// extends the selection AND nudges the content along.
    ///
    /// Implementation: single-tick-per-`Drag`-event. Each fresh `Drag`
    /// event past the edge advances `scroll_y` by `DRAG_AUTO_SCROLL_STEP`
    /// rows, clamped against the scrollable's cached geometry. If the
    /// user holds the cursor still past the edge without further mouse
    /// movement the scroll halts — terminals deliver no `Drag` events
    /// while the cursor sits motionless. A continuous-tick variant
    /// would need to ride the existing 60Hz animation loop and hold a
    /// "scroll_in_direction" latch; we deferred that to keep this v1
    /// localised to `handle_mouse` (no engine-loop changes required).
    /// The user-visible cost is needing to wiggle the cursor for very
    /// long selections, which is the same fallback browsers expose
    /// when their continuous-scroll timer ticks at a low rate.
    ///
    /// The selection range stays in absolute terminal cells (the existing
    /// model), but as `scroll_y` changes the cells *under* the highlight
    /// re-paint with new transcript content — so the highlighted region
    /// grows naturally as the user drags past the edge, matching what a
    /// human expects from "select past the bottom of the visible area".
    /// Refresh `selection_drag_in_content` from the current cursor
    /// position. Reads the captured scrollable's current `scroll_y`
    /// (which `auto_scroll_for_drag` may have just bumped) so the
    /// resolved content row tracks where the cursor *would* logically
    /// be in the transcript — past the bottom of the viewport clamps
    /// to the last visible content row, so the selection extends to
    /// the bottom of what's currently scrolled into view rather than
    /// off into nothing.
    fn update_drag_in_content(&mut self, x: u16, y: u16) {
        let Some(key) = self.selection_scroll_key.clone() else {
            return;
        };
        let Some(rect) = self.selection_scroll_rect else {
            return;
        };
        let Some(root) = self.reconciler.root.as_ref() else {
            return;
        };
        // General key lookup — captured selectable may be a Scrollable
        // (chat transcript), Column (sidebar), TextInput (prompt), or
        // any future variant `is_selectable` accepts.
        let Some(path) = find_widget_by_key(root, &key) else {
            return;
        };
        let mut cur = root;
        for &i in &path {
            let Some(c) = cur.children.get(i) else {
                return;
            };
            cur = c;
        }
        // scroll_y is only meaningful for Scrollable; non-scrollable
        // selectables anchor at content row 0 with screen row offsets
        // mapping directly to content rows.
        let scroll_y = match &cur.state {
            InstanceState::Scrollable(s) => s.scroll_y,
            _ => 0,
        };
        let content_w = scrollable_content_width(cur, rect);
        self.selection_drag_in_content = Some(screen_to_content(rect, content_w, scroll_y, x, y));
    }

    fn auto_scroll_for_drag(&mut self, _x: u16, y: u16) {
        let Some(key) = self.selection_scroll_key.clone() else {
            return;
        };
        // Cache the frame-clock before reaching into the reconciler tree:
        // the latch update below needs `now_ms` AND the mutable target
        // borrow runs through the same scope. Hoisting the read avoids
        // an `&self` / `&mut self` overlap.
        let now = self.now_ms();
        let Some(root) = self.reconciler.root.as_mut() else {
            return;
        };
        let Some(path) = find_scrollable_by_key(root, &key) else {
            return;
        };
        let Some(target) = mouse_instance_at_path(root, &path) else {
            return;
        };
        // Read painted rect (immutable reflection of the last layout).
        let Some(rect) = target.layout.painted_rect else {
            return;
        };
        // Edge zones: rows within `DRAG_AUTO_SCROLL_EDGE_ROWS` of the top
        // or bottom of the rect trigger a scroll. Past the rect entirely
        // also triggers (the natural "drag way past the bottom" case).
        let top = rect.row;
        let bottom = rect.row.saturating_add(rect.height);
        let direction: Option<AutoScrollDirection> =
            if y < top.saturating_add(DRAG_AUTO_SCROLL_EDGE_ROWS) {
                Some(AutoScrollDirection::Up)
            } else if y >= bottom.saturating_sub(DRAG_AUTO_SCROLL_EDGE_ROWS) {
                Some(AutoScrollDirection::Down)
            } else {
                None
            };
        // Update the latch: setting it on a fresh edge crossing arms the
        // continuous-tick path; a `Drag` back into the viewport clears it
        // so motionless cursors only scroll when actually past the edge.
        match direction {
            Some(dir) => {
                self.selection_auto_scroll_latch = Some(dir);
                // Reset the tick gate to the current frame-clock so the
                // first latched advance fires only after a full interval —
                // avoids a double-bump when the user crosses into the edge
                // zone (the `Drag` itself bumps once below; the latch's
                // first tick should be one interval later, not immediately).
                self.last_auto_scroll_tick_ms = now;
            }
            None => {
                self.selection_auto_scroll_latch = None;
            }
        }
        let delta: i32 = match direction {
            Some(AutoScrollDirection::Up) => -(DRAG_AUTO_SCROLL_STEP as i32),
            Some(AutoScrollDirection::Down) => DRAG_AUTO_SCROLL_STEP as i32,
            None => return,
        };
        if let InstanceState::Scrollable(s) = &mut target.state {
            scroll_by_signed(s, delta);
        }
    }

    /// Advance the captured scrollable's `scroll_y` by one row in the
    /// latched direction when at least `DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS`
    /// have passed since the previous tick. Re-resolves the drag's
    /// content-coord against the new `scroll_y` so the selection range
    /// keeps following the (motionless) cursor.
    ///
    /// Called from the binary's animation tick on every frame. No-op
    /// when the latch is clear, when no scrollable is captured, or when
    /// the cached tree has already gone away mid-drag (rare). Returns
    /// `true` when state mutated so the caller can mark dirty.
    fn tick_drag_auto_scroll(&mut self) -> bool {
        let Some(direction) = self.selection_auto_scroll_latch else {
            return false;
        };
        let now = self.now_ms();
        if now.saturating_sub(self.last_auto_scroll_tick_ms) < DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS {
            return false;
        }
        let Some(key) = self.selection_scroll_key.clone() else {
            return false;
        };
        let Some(root) = self.reconciler.root.as_mut() else {
            return false;
        };
        let Some(path) = find_scrollable_by_key(root, &key) else {
            return false;
        };
        let Some(target) = mouse_instance_at_path(root, &path) else {
            return false;
        };
        let prev_scroll_y = match &target.state {
            InstanceState::Scrollable(s) => s.scroll_y,
            _ => return false,
        };
        let delta: i32 = match direction {
            AutoScrollDirection::Up => -(DRAG_AUTO_SCROLL_STEP as i32),
            AutoScrollDirection::Down => DRAG_AUTO_SCROLL_STEP as i32,
        };
        if let InstanceState::Scrollable(s) = &mut target.state {
            scroll_by_signed(s, delta);
            // Already-clamped: scroll_y didn't move. Latch stays armed —
            // the user is still pressing past the edge — but we don't
            // pay the re-resolve / dirty cost on a no-op tick.
            if s.scroll_y == prev_scroll_y {
                self.last_auto_scroll_tick_ms = now;
                return false;
            }
        }
        self.last_auto_scroll_tick_ms = now;
        // Re-resolve the drag's content-coord against the new `scroll_y`.
        // Cursor's screen position hasn't changed (motionless drag), but
        // the content under it has — the new content row is what the
        // selection should extend to.
        if let Some((x, y)) = self.last_drag_screen_pos {
            self.update_drag_in_content(x, y);
        }
        self.needs_render = true;
        true
    }

    /// `true` while the continuous-tick auto-scroll latch is armed. The
    /// binary's animation tick reads this to decide whether to call
    /// [`Engine::tick_drag_auto_scroll`]; tests inspect it as a
    /// black-box assertion that a `Drag` past the edge armed the latch.
    pub fn has_drag_auto_scroll_latch(&self) -> bool {
        self.selection_auto_scroll_latch.is_some()
    }

    /// Advance one frame of latched auto-scroll if the gate has elapsed
    /// since the previous tick. Called by the binary on every animation
    /// tick (no-op when the latch is clear). Returns `true` when state
    /// mutated.
    pub fn drive_drag_auto_scroll_tick(&mut self) -> bool {
        self.tick_drag_auto_scroll()
    }

    fn try_wheel_scroll(&mut self, evt: &MouseMessage) -> Option<WheelScroll> {
        let root = self.reconciler.root.as_mut()?;
        let path = find_scrollable_path(root, evt.x, evt.y)?;
        let target = mouse_instance_at_path(root, &path)?;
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
        let target = mouse_instance_at_path(root, &path)?;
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
        let viewport_height =
            crate::layout::visible_line_count(value, *min_lines, *max_lines, width);
        let scroll_y_max = (crate::text_input::soft_wrapped_line_count(value, width)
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

    /// Render if dirty. Returns the ANSI bytes; `None` means "no work".
    pub fn set_frontend_error(&mut self, message: Option<String>) {
        if let Some(message) = message {
            let message: String = message
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            self.frontend_error.reconcile(WidgetDescription::Text {
                key: None,
                content: message,
                wrap: crate::desc::WrapMode::Word,
                style: None,
            });
        } else {
            self.frontend_error.root = None;
        }
        self.needs_render = true;
    }

    pub fn render_if_dirty(&mut self) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.needs_render) {
            return None;
        }
        install_render_time_ms(self.now_ms());
        let selection = self.current_selection();
        Some(self.renderer.render_with_overlay(
            self.reconciler.root.as_mut(),
            selection,
            self.frontend_error.root.as_mut(),
        ))
    }

    /// Plain-text snapshot of the most recently rendered frame.
    ///
    /// Each row's cells concatenated, rows joined by `\n`. Empty cells
    /// render as a single space; trailing whitespace is preserved (so
    /// rows are exactly `width` columns wide). Style information is
    /// dropped — see [`Engine::snapshot_ansi`] for a styled variant.
    ///
    /// **Pre-condition:** at least one [`Engine::render_if_dirty`] call
    /// must have produced a frame. Before any render, the buffer is
    /// all-blank and you'll get a `width × height` rectangle of spaces.
    ///
    /// Used by integration tests to assert exact visual output against a
    /// known terminal size — see `plugins/nefor-tui/tests/snapshot_test.rs`
    /// for the canonical pattern.
    pub fn snapshot(&self) -> String {
        let frame = self.renderer.last_frame();
        let mut out = String::new();
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for cell in &line.cells {
                out.push_str(&cell.text);
            }
        }
        out
    }

    /// Styled snapshot — text with inline ANSI SGR codes preserved.
    /// Style transitions emit a fresh SGR sequence; each row ends with a
    /// reset. Useful when a test wants to assert "this region is bold"
    /// without parsing the framebuffer directly.
    ///
    /// Pre-conditions match [`Engine::snapshot`].
    pub fn snapshot_ansi(&self) -> String {
        use crate::ansi::{write_style, SGR_RESET};
        let frame = self.renderer.last_frame();
        let mut out = String::new();
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let mut cur: Option<crate::desc::Style> = None;
            for cell in &line.cells {
                if Some(cell.style) != cur {
                    write_style(&mut out, &cell.style);
                    cur = Some(cell.style);
                }
                out.push_str(&cell.text);
            }
            out.push_str(SGR_RESET);
        }
        out
    }

    /// Styled snapshot with human-readable markers — `[bold]...[/bold]`,
    /// `[italic]...[/italic]`, `[underline]...[/underline]`. Colors are
    /// not annotated. Designed for golden-file tests where the diff
    /// stays readable across visual changes.
    ///
    /// Pre-conditions match [`Engine::snapshot`].
    pub fn snapshot_styled(&self) -> String {
        let frame = self.renderer.last_frame();
        let mut out = String::new();
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let mut bold = false;
            let mut italic = false;
            let mut underline = false;
            let mut strike = false;
            for cell in &line.cells {
                let s = cell.style;
                // Close in reverse order before opening new ones.
                if strike && !s.strikethrough {
                    out.push_str("[/strike]");
                    strike = false;
                }
                if underline && !s.underline {
                    out.push_str("[/underline]");
                    underline = false;
                }
                if italic && !s.italic {
                    out.push_str("[/italic]");
                    italic = false;
                }
                if bold && !s.bold {
                    out.push_str("[/bold]");
                    bold = false;
                }
                if !bold && s.bold {
                    out.push_str("[bold]");
                    bold = true;
                }
                if !italic && s.italic {
                    out.push_str("[italic]");
                    italic = true;
                }
                if !underline && s.underline {
                    out.push_str("[underline]");
                    underline = true;
                }
                if !strike && s.strikethrough {
                    out.push_str("[strike]");
                    strike = true;
                }
                out.push_str(&cell.text);
            }
            // Close any still-open markers at row end.
            if strike {
                out.push_str("[/strike]");
            }
            if underline {
                out.push_str("[/underline]");
            }
            if italic {
                out.push_str("[/italic]");
            }
            if bold {
                out.push_str("[/bold]");
            }
        }
        out
    }
}

/// Locate a scrollable by user_key in the instance tree. Returns the
/// path (sequence of child indices from the root) or `None` if no
/// matching scrollable exists. Used by `apply_scroll_command` so a
/// Lua-side `tui.scroll_to(key, ...)` resolves the right instance.
/// Width of the scrollable's content area — the painted rect width
/// minus the scrollbar gutter when one is visible. Mirrors the
/// `inner_w` calculation `paint_scrollable` uses each frame so the
/// content-coord copy path reads the same cells the renderer painted.
fn scrollable_content_width(inst: &WidgetInstance, rect: crate::layout::Rect) -> u16 {
    let (mode, content_h, viewport_h) = match (&inst.last_desc, &inst.state) {
        (WidgetDescription::Scrollable { scrollbar, .. }, InstanceState::Scrollable(s)) => {
            (*scrollbar, s.content_height, s.viewport_height)
        }
        _ => return rect.width,
    };
    let bar = match mode {
        crate::scrollable::ScrollbarMode::Always => true,
        crate::scrollable::ScrollbarMode::Auto => content_h > viewport_h,
        crate::scrollable::ScrollbarMode::Never => false,
    };
    if bar {
        rect.width.saturating_sub(1)
    } else {
        rect.width
    }
}

/// Map a screen `(x, y)` cursor coord to the scrollable's content-coord
/// `(col_in_content, row_in_content)`. The y axis is anchored on the
/// scrollable's *current* `scroll_y` so the resolved row names a
/// transcript line: scrolling between Click and Up doesn't drift it.
/// Both axes are clamped to the scrollable's content geometry — a
/// cursor past the rect's bottom resolves to the last visible content
/// row, mirroring browser behaviour where dragging past the viewport
/// extends the selection to the bottom of what the user can see.
fn screen_to_content(
    rect: crate::layout::Rect,
    content_w: u16,
    scroll_y: u16,
    x: u16,
    y: u16,
) -> (u16, u16) {
    let dy_clamped = if y < rect.row {
        0
    } else {
        let dy = y - rect.row;
        let last_row = rect.height.saturating_sub(1);
        dy.min(last_row)
    };
    let row_in_content = scroll_y.saturating_add(dy_clamped);
    let dx_clamped = if x < rect.col {
        0
    } else {
        let dx = x - rect.col;
        let last_col = content_w.saturating_sub(1);
        dx.min(last_col)
    };
    (dx_clamped, row_in_content)
}

fn find_scrollable_by_key(root: &WidgetInstance, key: &str) -> Option<Vec<usize>> {
    find_path(root, &|inst| {
        matches!(inst.kind(), InstanceKind::Scrollable) && inst.last_desc.user_key() == Some(key)
    })
}

fn find_widget_by_key(root: &WidgetInstance, key: &str) -> Option<Vec<usize>> {
    find_path(root, &|inst| inst.last_desc.user_key() == Some(key))
}

/// A kept child that had nothing to keep.
fn is_missing(inst: &WidgetInstance) -> bool {
    inst.kind() == InstanceKind::Kept
}

fn find_path(
    root: &WidgetInstance,
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<Vec<usize>> {
    fn walk(
        inst: &WidgetInstance,
        matches: &impl Fn(&WidgetInstance) -> bool,
        path: &mut Vec<usize>,
    ) -> bool {
        if matches(inst) {
            return true;
        }
        for (i, child) in inst.children.iter().enumerate() {
            path.push(i);
            if walk(child, matches, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    walk(root, matches, &mut path).then_some(path)
}

type WheelScroll = (
    Option<crate::view_protocol::WidgetKey>,
    Option<String>,
    ScrollPosition,
);

fn scroll_action(widget: &WidgetInstance) -> Option<String> {
    match &widget.last_desc {
        WidgetDescription::Scrollable { on_scroll, .. } => on_scroll.clone(),
        _ => None,
    }
}

fn wheel_delta(evt: &MouseMessage) -> Option<i32> {
    match evt.button {
        Some("up") => Some(-i32::from(WHEEL_STEP_ROWS)),
        Some("down") => Some(i32::from(WHEEL_STEP_ROWS)),
        _ => None,
    }
}

type AnimationTest = dyn Fn(Option<usize>, crate::animation::AnimationSample) -> bool;

/// Whether `test` holds for a mounted animation, given the frame it drew last
/// and the one `now_ms` asks for.
fn any_animation(inst: &WidgetInstance, now_ms: u64, test: &AnimationTest) -> bool {
    if let (
        WidgetDescription::Animation {
            frames,
            duration_ms,
            iterations,
            direction,
            ..
        },
        InstanceState::Animation(state),
    ) = (&inst.last_desc, &inst.state)
    {
        if !frames.is_empty() && *duration_ms > 0 {
            let mount = state.mount_time_ms.unwrap_or(now_ms);
            let sample = animation_sample(
                frames.len(),
                *duration_ms,
                *iterations,
                *direction,
                mount,
                now_ms,
            );
            return test(state.drawn_frame, sample);
        }
    }
    inst.children.iter().any(|c| any_animation(c, now_ms, test))
}

#[cfg(test)]
mod view_tests {
    use super::*;
    use crate::view_protocol::{AppendError, DisplayFrame, WidgetKey};

    fn update(engine: &mut Engine, line: &str) -> Result<(), TuiError> {
        let DisplayFrame::View(update) = serde_json::from_str(line).unwrap() else {
            panic!("expected view update")
        };
        engine.update_view(update)
    }

    #[test]
    fn json_lines_append_to_the_displayed_markdown_in_order() {
        let mut engine = Engine::new(30, 5);
        let lines = [
            r#"{"kind":"view","root":{"kind":"column","children":[{"kind":"markdown","source":"**ca","wrap":"word","key":"stream"}],"gap":0,"selectable":false}}"#,
            r#"{"kind":"append","key":"stream","text":"fé**"}"#,
            r#"{"kind":"append","key":"stream","text":"\n\nnext"}"#,
        ];
        update(&mut engine, lines[0]).unwrap();
        engine.render_if_dirty().unwrap();
        let root = engine.reconciler.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);
        for line in &lines[1..] {
            // A fresh instance has no previous paint, even in the same child slot.
            let painted = engine.reconciler.root.as_ref().unwrap().children[0]
                .layout
                .painted_rect
                .unwrap();
            update(&mut engine, line).unwrap();
            let child = &engine.reconciler.root.as_ref().unwrap().children[0];
            assert_eq!(child.layout.painted_rect, Some(painted));
            engine.render_if_dirty().unwrap();
        }
        let frame = engine.snapshot();
        let rendered: Vec<_> = frame
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(rendered, ["café", "next"]);
    }

    #[test]
    fn rejected_append_leaves_the_view_unchanged() {
        let mut engine = Engine::new(30, 5);
        let append = r#"{"kind":"append","key":"stream","text":" more"}"#;
        let key = WidgetKey("stream".into());
        assert!(
            matches!(update(&mut engine,append),Err(TuiError::Append(AppendError::MissingTarget(k))) if k == key)
        );
        update(&mut engine,r#"{"kind":"view","root":{"kind":"stack","children":[{"kind":"text","key":"stream","content":"first","wrap":"word"},{"kind":"text","key":"stream","content":"first","wrap":"word"}]}}"#).unwrap();
        let leaves = |engine: &Engine| {
            engine
                .reconciler
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .map(|child| child.last_desc.clone())
                .collect::<Vec<_>>()
        };
        let original = leaves(&engine);
        assert!(
            matches!(update(&mut engine,append),Err(TuiError::Append(AppendError::AmbiguousTarget(k))) if k == key)
        );
        assert_eq!(leaves(&engine), original);
    }
}
