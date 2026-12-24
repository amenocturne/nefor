//! Sizes and places the widgets of a view, and has each draw itself.
//!
//! 1. **Measure** ([`layout`]): a parent passes [`Constraints`] to a child and
//!    the child returns the [`Size`] it takes within them. What the drawing
//!    needs to know later is kept on the instance.
//! 2. **Draw** ([`paint`]): a parent gives each child its [`Rect`]. No widget
//!    draws past the columns it was given.

use std::ops::Range;

use crate::frame::FrameBuffer;
use crate::instance::{InstanceKind, WidgetInstance};
use crate::widgets::animation::{layout_animation, paint_animation};
use crate::widgets::fill::{layout_fill, paint_fill};
use crate::widgets::flex::{
    layout_column, layout_expanded, layout_row, layout_spacer, paint_column, paint_row,
};
use crate::widgets::markdown::{layout_markdown, paint_markdown};
use crate::widgets::placement::{
    layout_align, layout_anchored, layout_constrained, layout_padding, layout_stack, paint_align,
    paint_anchored, paint_padding, paint_passthrough, paint_stack,
};
use crate::widgets::scrollable::{layout_scrollable, paint_scrollable};
use crate::widgets::text::{layout_spans, layout_text, paint_spans, paint_text};
use crate::widgets::text_input::draw::{layout_text_input, paint_text_input};

/// Box constraints flowing down from parent to child during the measure
/// pass. A child must return a [`Size`] within these bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Constraints {
    pub min_width: u16,
    pub max_width: u16,
    pub min_height: u16,
    pub max_height: u16,
}

impl Constraints {
    /// "Loose" constraints: any size from `0` up to the given maximums.
    pub fn loose(max_width: u16, max_height: u16) -> Self {
        Constraints {
            min_width: 0,
            max_width,
            min_height: 0,
            max_height,
        }
    }

    /// Clamp `size` so each axis sits within `[min, max]`.
    pub fn constrain(&self, size: Size) -> Size {
        Size {
            width: size.width.clamp(self.min_width, self.max_width),
            height: size.height.clamp(self.min_height, self.max_height),
        }
    }
}

/// Result of the measure pass: the actual size the child chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

/// A positioned rectangle in the frame buffer, used by the paint pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub row: u16,
    pub col: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub fn rows(&self) -> Range<u16> {
        self.row..self.row.saturating_add(self.height)
    }

    pub fn cols(&self) -> Range<u16> {
        self.col..self.col.saturating_add(self.width)
    }
}

/// Measure pass — returns the size `inst` would take inside `c`.
///
/// Side-effect: stores the measured size and any per-primitive layout
/// metadata in `inst.layout`, so the paint pass can position children
/// without re-measuring.
pub fn layout(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let is_text = matches!(
        inst.kind(),
        InstanceKind::Text | InstanceKind::Spans | InstanceKind::Markdown
    );
    let mut known = inst.layout.leaf_sizes.into_iter().flatten();
    if let Some((_, size)) = known.find(|(known, _)| *known == c) {
        inst.layout.size = size;
        return size;
    }
    let size = match inst.kind() {
        InstanceKind::Kept => c.constrain(Size::default()),
        InstanceKind::Text => layout_text(inst, c),
        InstanceKind::Spans => layout_spans(inst, c),
        InstanceKind::Markdown => layout_markdown(inst, c),
        InstanceKind::Animation => layout_animation(inst, c),
        InstanceKind::Column => layout_column(inst, c),
        InstanceKind::Row => layout_row(inst, c),
        InstanceKind::Padding => layout_padding(inst, c),
        InstanceKind::Stack => layout_stack(inst, c),
        InstanceKind::Expanded => layout_expanded(inst, c),
        InstanceKind::Spacer => layout_spacer(inst, c),
        InstanceKind::Fill => layout_fill(inst, c),
        InstanceKind::Constrained => layout_constrained(inst, c),
        InstanceKind::Align => layout_align(inst, c),
        InstanceKind::Anchored => layout_anchored(inst, c),
        InstanceKind::TextInput => layout_text_input(inst, c),
        InstanceKind::Scrollable => layout_scrollable(inst, c),
    };
    if is_text {
        inst.layout.leaf_sizes = [Some((c, size)), inst.layout.leaf_sizes[0]];
    }
    inst.layout.size = size;
    size
}

/// Paint pass — `inst` paints itself into `out` at the given `rect`.
/// `inst.layout` must have been populated by a prior `layout` call. As a
/// side effect, the painted rect is recorded on the instance so the
/// mouse hit-test (and any other post-paint walk) can map a screen
/// coord to the deepest enclosing instance.
pub fn paint(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let window = out.rows();
    let (top, bottom) = (rect.row as usize, rect.row as usize + rect.height as usize);
    if rect.width == 0 || rect.height == 0 || bottom <= window.start || top >= window.end {
        // Clipped or scrolled away: clear any prior rect so the hit-test
        // doesn't see stale geometry from a previous frame.
        inst.layout.painted_rect = None;
        return;
    }
    inst.layout.painted_rect = Some(rect);
    match inst.kind() {
        InstanceKind::Text => paint_text(inst, rect, out),
        InstanceKind::Spans => paint_spans(inst, rect, out),
        InstanceKind::Markdown => paint_markdown(inst, rect, out),
        InstanceKind::Animation => paint_animation(inst, rect, out),
        InstanceKind::Column => paint_column(inst, rect, out),
        InstanceKind::Row => paint_row(inst, rect, out),
        InstanceKind::Padding => paint_padding(inst, rect, out),
        InstanceKind::Stack => paint_stack(inst, rect, out),
        InstanceKind::Expanded | InstanceKind::Constrained => paint_passthrough(inst, rect, out),
        InstanceKind::Spacer | InstanceKind::Kept => { /* empty */ }
        InstanceKind::Fill => paint_fill(inst, rect, out),
        InstanceKind::Align => paint_align(inst, rect, out),
        InstanceKind::Anchored => paint_anchored(inst, rect, out),
        InstanceKind::TextInput => paint_text_input(inst, rect, out),
        InstanceKind::Scrollable => paint_scrollable(inst, rect, out),
    }
}

/// Convenience: drive the full two-pass over `root` and paint into `out`.
/// The renderer calls this; tests use it too.
pub fn layout_and_paint(root: &mut WidgetInstance, width: u16, height: u16, out: &mut FrameBuffer) {
    let _ = layout(root, Constraints::loose(width, height));
    paint(
        root,
        Rect {
            row: 0,
            col: 0,
            width,
            height,
        },
        out,
    );
}

#[cfg(test)]
mod tests;
