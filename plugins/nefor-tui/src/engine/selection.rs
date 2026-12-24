//! Selecting text with the mouse: where a drag may start, what it covers, how
//! the list under it scrolls along, and the text that is copied.

use super::Engine;
use crate::desc::{ScrollbarMode, WidgetDescription};
use crate::find::{
    find_scrollable_by_key, find_selectable_path, find_widget_by_key, instance_at_path,
};
use crate::frame::FrameBuffer;
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{self, Rect};
use crate::widgets::scrollable::scroll_by_signed;

/// Rows the auto-scroll-while-dragging path advances per fresh `Drag`
/// event past (or near) the edge. One row keeps the scroll smooth
/// relative to mouse movement: a 30-row drag past the bottom advances
/// `scroll_y` by ~30, which in chat / transcript surfaces matches the
/// natural "selection follows the cursor as content scrolls into view".
pub const DRAG_AUTO_SCROLL_STEP: u16 = 1;

/// Edge zone (in rows from the top / bottom of the painted rect) where
/// a `Drag` event triggers an auto-scroll tick. `0` would only trigger
/// past the rect entirely (a strict "past-the-edge" interpretation);
/// `1` matches what browsers expose — drag onto the last visible row
/// AND past it both kick the auto-scroll, so the user doesn't have to
/// land the cursor exactly past the boundary to start scrolling.
pub const DRAG_AUTO_SCROLL_EDGE_ROWS: u16 = 1;

/// Minimum gap between continuous-tick auto-scroll advances while the
/// user holds the cursor motionless past the edge of a captured
/// scrollable. Drives the latch's tick gate: every animation frame
/// that's at least this many ms past the previous tick advances
/// `scroll_y` by `DRAG_AUTO_SCROLL_STEP`. 60ms ≈ 16 rows/sec, matching
/// typical text-editor auto-scroll speed — fast enough that long
/// selections feel responsive, slow enough to stay controllable. The
/// 60Hz animation tick (~16ms) is too fast on its own; this gate
/// throttles it down to something the human eye can track.
pub const DRAG_AUTO_SCROLL_LATCH_INTERVAL_MS: u64 = 60;

/// Direction of the continuous auto-scroll latch. `Up` scrolls toward
/// the start of the content (decreases `scroll_y`); `Down` scrolls toward
/// the end (increases `scroll_y`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoScrollDirection {
    Up,
    Down,
}

impl Engine {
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
    pub(super) fn current_selection(&self) -> Option<SelectionHighlight> {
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
    pub(super) fn finalise_selection(&mut self, x: u16, y: u16) -> Option<String> {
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

    /// Paint the selected rows of the captured selectable into a scratch
    /// frame buffer and read the text from it. Anchor and drag are content
    /// coords, so rows that have scrolled away are copied too.
    ///
    /// Two shapes:
    /// - **Scrollable** — its *child* is painted, at the content size from
    ///   the last layout pass.
    /// - **Non-scrollable** (sidebar Column, prompt TextInput) — the widget
    ///   itself is painted at `rect`'s size. Content-coord = screen-coord
    ///   relative to the rect's top-left, since there's no scrolled content.
    ///
    /// Returns `None` when the captured widget is no longer in the
    /// tree or when its geometry is unusable (no render has fired
    /// yet). The caller drops the dispatch silently rather than
    /// synthesising a copy from a stale framebuffer.
    fn extract_selection_from_selectable(
        &mut self,
        key: &str,
        rect: Rect,
        anchor: (u16, u16),
        drag: (u16, u16),
    ) -> Option<String> {
        let root = self.reconciler.root.as_mut()?;
        let path = find_widget_by_key(root, key)?;
        let target = instance_at_path(root, &path)?;

        let (width, height, painted) = match &target.state {
            InstanceState::Scrollable(s) => (
                scrollable_content_width(target, rect),
                s.content_height,
                target.children.first_mut(),
            ),
            _ => (rect.width, rect.height, Some(target)),
        };
        if width == 0 || height == 0 {
            return None;
        }
        let mut range = SelectionRange::normalised(anchor, drag);
        let first = range.start_row;
        let rows = height
            .min(range.end_row.saturating_add(1))
            .saturating_sub(first);
        let mut scratch = FrameBuffer::with_offset(width, rows, first as usize);
        if let Some(painted) = painted {
            let content = Rect {
                row: 0,
                col: 0,
                width,
                height,
            };
            layout::paint(painted, content, &mut scratch);
        }
        range.start_row -= first;
        range.end_row -= first;
        Some(extract_selection_text(&scratch, range))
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
    pub(super) fn resolve_selectable_anchor_at_click(
        &self,
        x: u16,
        y: u16,
    ) -> Option<(String, Rect, (u16, u16))> {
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
    pub(super) fn update_drag_in_content(&mut self, x: u16, y: u16) {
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

    pub(super) fn auto_scroll_for_drag(&mut self, _x: u16, y: u16) {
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
        let Some(target) = instance_at_path(root, &path) else {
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
    pub fn drive_drag_auto_scroll_tick(&mut self) -> bool {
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
        let Some(target) = instance_at_path(root, &path) else {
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
    /// [`Engine::drive_drag_auto_scroll_tick`]; tests inspect it as a
    /// black-box assertion that a `Drag` past the edge armed the latch.
    pub fn has_drag_auto_scroll_latch(&self) -> bool {
        self.selection_auto_scroll_latch.is_some()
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
pub(crate) fn scrollable_content_width(inst: &WidgetInstance, rect: Rect) -> u16 {
    let (mode, content_h, viewport_h) = match (&inst.last_desc, &inst.state) {
        (WidgetDescription::Scrollable { scrollbar, .. }, InstanceState::Scrollable(s)) => {
            (*scrollbar, s.content_height, s.viewport_height)
        }
        _ => return rect.width,
    };
    let bar = match mode {
        ScrollbarMode::Always => true,
        ScrollbarMode::Auto => content_h > viewport_h,
        ScrollbarMode::Never => false,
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
pub(crate) fn screen_to_content(
    rect: Rect,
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

/// Cell range produced by a finished drag. Coordinates are absolute
/// terminal cells; the engine extracts text from the framebuffer using
/// `(start_col, start_row) -> (end_col, end_row)` in line-flow order
/// (browser-style: first row from `start_col` to end-of-row, middle rows
/// full width, last row from start-of-row to `end_col`). Both ends are
/// inclusive; the engine resolves an empty drag (start == end) by
/// extracting the single cell's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionRange {
    pub start_col: u16,
    pub start_row: u16,
    pub end_col: u16,
    pub end_row: u16,
}

impl SelectionRange {
    /// Build a range from raw `(start, end)` cell coordinates. The two
    /// ends are normalised so `(start_row, start_col)` always precedes
    /// `(end_row, end_col)` in reading order — the renderer and the text
    /// extractor both rely on that invariant.
    pub fn normalised(start: (u16, u16), end: (u16, u16)) -> Self {
        let (s, e) = if (start.1, start.0) <= (end.1, end.0) {
            (start, end)
        } else {
            (end, start)
        };
        SelectionRange {
            start_col: s.0,
            start_row: s.1,
            end_col: e.0,
            end_row: e.1,
        }
    }

    /// `(col_start, col_end_inclusive)` for `row` under line-flow shape.
    /// Returns `None` when the row sits outside the selection's vertical
    /// span. The end column is inclusive — caller iterates `start..=end`.
    pub fn row_span(&self, row: u16, line_width: u16) -> Option<(u16, u16)> {
        if line_width == 0 {
            return None;
        }
        let last_col = line_width.saturating_sub(1);
        if row < self.start_row || row > self.end_row {
            return None;
        }
        if self.start_row == self.end_row {
            // Single-row selection — the cells between the two columns,
            // honouring whichever end sits leftmost.
            let (a, b) = if self.start_col <= self.end_col {
                (self.start_col, self.end_col)
            } else {
                (self.end_col, self.start_col)
            };
            Some((a.min(last_col), b.min(last_col)))
        } else if row == self.start_row {
            Some((self.start_col.min(last_col), last_col))
        } else if row == self.end_row {
            Some((0, self.end_col.min(last_col)))
        } else {
            Some((0, last_col))
        }
    }
}

/// Highlight payload the engine hands the renderer per frame. Built
/// from the captured selectable widget's content-coord anchor + drag
/// pair plus its painted rect and current `scroll_y`. The renderer
/// walks each visible cell of `clip`, maps it to the content-coord row
/// it currently shows, and flips the reverse-video bit when the
/// resolved content-coord is inside `[anchor, drag]` in line-flow
/// order. Decoupled from screen-coord selection bounds so a drag that
/// crosses an auto-scroll boundary keeps the originally-anchored row
/// fully highlighted even after that row scrolls past the viewport
/// edge — pre-fix the screen-coord path painted "anchor (clamped to
/// row 0), drag-col" instead of "row 0 from col 0 to drag-col" once
/// the anchor scrolled out of frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionHighlight {
    /// Anchor in content coords: `(col, row_in_content)`.
    pub anchor: (u16, u16),
    /// Drag end in content coords: `(col, row_in_content)`.
    pub drag: (u16, u16),
    /// Clip rect (screen cells). Highlights paint only inside this
    /// rect — cells in neighbouring panels stay un-reversed.
    pub clip: layout::Rect,
    /// Content-row offset of `clip.row`'s first visible row. For
    /// non-scrollable selectables this is `0` (content-coord = screen
    /// coord relative to the rect's top-left).
    pub scroll_y: u16,
}

/// Walk every cell inside `highlight.clip` and toggle its `reverse` SGR
/// bit when the cell's content-coord position falls inside the
/// `[anchor, drag]` content range in line-flow order. We use the
/// terminal's own reverse-video so the highlight stays neutral against
/// any user theme — no engine-baked colors.
///
/// Resolves each screen-cell `(col, row)` to a content-coord
/// `(col_in_content, row_in_content)` via the rect + scroll_y: cells
/// outside the rect stay un-flipped, and cells inside the rect with a
/// content-coord row past the captured widget's content extent stay
/// un-flipped (line-flow order doesn't include cells that don't exist
/// in the content). The "in range" predicate is the standard line-flow
/// shape — first row from anchor.col to end-of-row, middle rows full
/// width, last row from start-of-row to drag.col — applied in content
/// coords so a row that scrolled past the viewport edge produces a
/// fully-highlighted top visible row, matching the user's expectation
/// of "the rows above the cursor are fully selected".
pub(crate) fn apply_selection_highlight_in_content_coords(
    buf: &mut FrameBuffer,
    highlight: SelectionHighlight,
) {
    let height = buf.lines.len() as u16;
    if height == 0 {
        return;
    }
    let width = buf.lines.first().map(|l| l.cells.len() as u16).unwrap_or(0);
    if width == 0 {
        return;
    }
    let SelectionHighlight {
        anchor,
        drag,
        clip,
        scroll_y,
    } = highlight;
    // Normalise anchor + drag into line-flow order (start <= end).
    let (start, end) = if (anchor.1, anchor.0) <= (drag.1, drag.0) {
        (anchor, drag)
    } else {
        (drag, anchor)
    };
    let (start_col, start_row) = start;
    let (end_col, end_row) = end;
    // Walk each cell inside the clip rect on the screen; map to content
    // coords via scroll_y; check inclusion against the content range.
    let row_lo = clip.row;
    let row_hi = clip
        .row
        .saturating_add(clip.height)
        .min(height)
        .saturating_sub(1);
    let col_lo = clip.col;
    let col_hi = clip
        .col
        .saturating_add(clip.width)
        .min(width)
        .saturating_sub(1);
    if row_lo > row_hi || col_lo > col_hi {
        return;
    }
    for screen_row in row_lo..=row_hi {
        // Content row currently shown at this screen row.
        let content_row = scroll_y.saturating_add(screen_row.saturating_sub(clip.row));
        if content_row < start_row || content_row > end_row {
            continue;
        }
        // Per-row column span in content coords (line-flow shape on
        // the content row axis), then offset back into screen-cell
        // columns relative to clip.col.
        let (content_c0, content_c1) = if start_row == end_row {
            // Single content-row selection — bounded both sides.
            let (a, b) = if start_col <= end_col {
                (start_col, end_col)
            } else {
                (end_col, start_col)
            };
            (a, b)
        } else if content_row == start_row {
            // First row: anchor column to end-of-content-row.
            (start_col, u16::MAX)
        } else if content_row == end_row {
            // Last row: 0 to drag column.
            (0, end_col)
        } else {
            // Middle row: full width.
            (0, u16::MAX)
        };
        // Map content cols → screen cols inside the clip rect. A
        // non-scrollable selectable shares col origin with the rect
        // (col_in_content = screen_col - clip.col); the same mapping
        // applies for scrollables since the col axis isn't scrolled.
        let screen_lo = clip.col.saturating_add(content_c0).max(col_lo);
        let screen_hi = clip
            .col
            .saturating_add(content_c1.min(clip.width.saturating_sub(1)))
            .min(col_hi);
        if screen_lo > screen_hi {
            continue;
        }
        let line = &mut buf.lines[screen_row as usize];
        for col in screen_lo..=screen_hi {
            if let Some(cell) = line.cells.get_mut(col as usize) {
                cell.style.reverse = !cell.style.reverse;
            }
        }
    }
}

/// Extract plain-text from the framebuffer's cells covered by `range`.
/// Each row's cells are joined into a string, trailing whitespace is
/// trimmed per row, and rows are joined with `\n`. Empty selections
/// (range entirely outside the buffer) yield `""`.
pub fn extract_selection_text(buf: &FrameBuffer, range: SelectionRange) -> String {
    let height = buf.lines.len() as u16;
    if height == 0 {
        return String::new();
    }
    let width = buf.lines.first().map(|l| l.cells.len() as u16).unwrap_or(0);
    let mut rows: Vec<String> = Vec::new();
    for row in range.start_row..=range.end_row {
        if row >= height {
            break;
        }
        let Some((c0, c1)) = range.row_span(row, width) else {
            rows.push(String::new());
            continue;
        };
        let mut piece = String::new();
        let line = &buf.lines[row as usize];
        for col in c0..=c1 {
            if let Some(cell) = line.cells.get(col as usize) {
                piece.push_str(&cell.text);
            }
        }
        // Trim only trailing whitespace; leading spaces may be intentional
        // (e.g. indentation inside a code block).
        while piece.ends_with(' ') {
            piece.pop();
        }
        rows.push(piece);
    }
    rows.join("\n")
}

#[cfg(test)]
mod tests;
