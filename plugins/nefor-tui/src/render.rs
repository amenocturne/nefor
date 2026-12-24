//! Line-diff renderer.
//!
//! The renderer holds a rolling pair of frame buffers — `prev` (last
//! flushed) and `next` (in-progress). Each frame:
//! 1. Reset `next` to blank cells.
//! 2. Walk the instance tree via `layout::paint`, which writes into
//!    `next`.
//! 3. Compare `next` against `prev` row-by-row; emit only the dirty rows.
//! 4. Swap.
//!
//! Output is wrapped in DEC mode 2026 (synchronized output) so partial
//! frames never make it to the screen.

use std::sync::Arc;

use crate::ansi::{
    write_move_to, write_style, CLEAR_LINE, CLEAR_SCREEN, HIDE_CURSOR, SGR_RESET, SYNC_BEGIN,
    SYNC_END,
};
use crate::desc::Style;
use crate::engine::selection::{apply_selection_highlight_in_content_coords, SelectionHighlight};
use crate::frame::{char_width, FrameBuffer, StyledChar};
use crate::instance::WidgetInstance;
use crate::layout::{self, Constraints, Rect, Size};

#[derive(Debug)]
pub struct Renderer {
    width: u16,
    height: u16,
    prev: FrameBuffer,
    next: FrameBuffer,
    needs_full: bool,
}

impl Renderer {
    pub fn new(width: u16, height: u16) -> Self {
        Renderer {
            width,
            height,
            prev: FrameBuffer::new(width, height),
            next: FrameBuffer::new(width, height),
            needs_full: true,
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.prev = FrameBuffer::new(width, height);
        self.next = FrameBuffer::new(width, height);
        self.needs_full = true;
    }

    /// The last frame buffer painted via [`Renderer::render`]. After
    /// `render()` swaps `prev` and `next`, the just-painted frame lives
    /// in `prev`. Used by `Engine::snapshot()` for integration testing
    /// against exact visual output.
    ///
    /// Before the first render, returns an all-blank buffer of the
    /// configured size.
    pub fn last_frame(&self) -> &FrameBuffer {
        &self.prev
    }

    pub fn link_at(&self, x: u16, y: u16) -> Option<Arc<str>> {
        self.prev
            .lines
            .get(y as usize)?
            .get(x as usize)?
            .link
            .clone()
    }

    /// Render `root` and return the ANSI byte stream that brings the
    /// terminal up to date. Subsequent calls diff against the prior
    /// frame's contents.
    pub fn render(&mut self, root: &mut WidgetInstance) -> Vec<u8> {
        self.render_with_selection(root, None)
    }

    /// Like [`Renderer::render`] but applies `highlight`'s reverse-video
    /// highlight to the cells covered by the captured selectable's
    /// anchor + drag pair before emitting ANSI. Selection is engine
    /// state, not layout state — we paint the tree first, then
    /// post-process the framebuffer so existing widget paint paths stay
    /// oblivious to the selection mechanism.
    ///
    /// `highlight` carries the content-coord range, the captured
    /// selectable widget's painted rect, and the widget's current
    /// `scroll_y`. The highlight resolves each visible cell of the rect
    /// to its content-coord row and paints reverse-video only when that
    /// content-coord lies inside `[anchor, drag]` in line-flow order.
    /// Cells outside the rect stay un-highlighted even when the user
    /// drags past the widget's edge into a neighbouring panel.
    pub fn render_with_selection(
        &mut self,
        root: &mut WidgetInstance,
        highlight: Option<SelectionHighlight>,
    ) -> Vec<u8> {
        self.render_with_overlay(Some(root), highlight, None)
    }

    /// Transient diagnostics are painted independently so they cannot remount
    /// the composition or discard editor/scroll state.
    #[doc(hidden)]
    pub fn render_with_overlay(
        &mut self,
        root: Option<&mut WidgetInstance>,
        highlight: Option<SelectionHighlight>,
        overlay: Option<&mut WidgetInstance>,
    ) -> Vec<u8> {
        self.next.clear();
        if let Some(root) = root {
            reset_layout_state(root);
            let size = Size {
                width: self.width,
                height: self.height,
            };
            layout::layout(root, Constraints::up_to(size));
            layout::paint(root, Rect::whole(size), &mut self.next);
        }
        if let Some(h) = highlight {
            apply_selection_highlight_in_content_coords(&mut self.next, h);
        }
        if let Some(overlay) = overlay {
            reset_layout_state(overlay);
            // Only its own rows: the view stays readable below.
            let height = layout::layout(
                overlay,
                Constraints::up_to(Size {
                    width: self.width,
                    height: self.height,
                }),
            )
            .height;
            let rows = Rect {
                row: 0,
                col: 0,
                width: self.width,
                height,
            };
            layout::paint(overlay, rows, &mut self.next);
        }
        let bytes = if self.needs_full {
            self.emit_full()
        } else {
            self.emit_diff()
        };
        std::mem::swap(&mut self.prev, &mut self.next);
        self.needs_full = false;
        bytes
    }

    fn emit_full(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str(SYNC_BEGIN);
        out.push_str(CLEAR_SCREEN);
        for (i, line) in self.next.lines.iter().enumerate() {
            write_move_to(&mut out, i as u16, 0);
            out.push_str(CLEAR_LINE);
            push_line(&mut out, line);
        }
        out.push_str(HIDE_CURSOR);
        out.push_str(SYNC_END);
        out.into_bytes()
    }

    fn emit_diff(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str(SYNC_BEGIN);
        for (i, (next_line, prev_line)) in self
            .next
            .lines
            .iter()
            .zip(self.prev.lines.iter())
            .enumerate()
        {
            if next_line == prev_line {
                continue;
            }
            write_move_to(&mut out, i as u16, 0);
            out.push_str(CLEAR_LINE);
            push_line(&mut out, next_line);
        }
        out.push_str(HIDE_CURSOR);
        out.push_str(SYNC_END);
        out.into_bytes()
    }
}

/// Walk `inst` and reset every instance's `layout` cache so a fresh
/// measure pass starts clean. Layout state is not part of `InstanceState`
/// (which the reconciler preserves verbatim across rebuilds), but it
/// still lives on each instance and would otherwise leak per-frame data.
fn reset_layout_state(inst: &mut WidgetInstance) {
    inst.painted = None;
    for c in inst.children.iter_mut() {
        reset_layout_state(c);
    }
}

fn push_line(out: &mut String, line: &[StyledChar]) {
    let mut current_style: Option<Style> = None;
    let mut i = 0;
    while i < line.len() {
        let cell = &line[i];
        if Some(cell.style) != current_style {
            write_style(out, &cell.style);
            current_style = Some(cell.style);
        }
        out.push(cell.ch);
        // Wide chars (East-Asian Wide / Fullwidth / most emoji) advance
        // the terminal cursor by their display width, not by 1. The
        // painter records a wide char as one model cell with the glyph
        // plus (w - 1) trailing "spillover" blank cells (so prior-frame
        // ink doesn't bleed and neighbouring writes know the cell is
        // taken). The terminal already moves the cursor past those
        // spillover cells when it renders the wide glyph, so emitting
        // them as ASCII spaces here would push every subsequent cell on
        // the row right by (w - 1) per wide char — visible as the panel
        // divider shifting right one cell per emoji on the rows that
        // contain emoji. Skip the spillover cells in the byte stream;
        // their model state is purely a paint-side bookkeeping device.
        let w = char_width(cell.ch).max(1);
        i += w;
    }
    out.push_str(SGR_RESET);
}
