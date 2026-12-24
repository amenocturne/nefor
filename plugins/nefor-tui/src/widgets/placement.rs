//! Containers that only place or bound their children: padding, stack,
//! constrained, align and anchored.

use crate::desc::{Alignment, Anchor, Dimension, WidgetDescription};
use crate::frame::FrameBuffer;
use crate::instance::WidgetInstance;
use crate::layout::{layout, paint, Constraints, Rect, Size};

pub(crate) fn layout_padding(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (top, right, bottom, left) = match &inst.last_desc {
        WidgetDescription::Padding {
            top,
            right,
            bottom,
            left,
            ..
        } => (*top, *right, *bottom, *left),
        _ => {
            tracing::warn!("layout_padding: kind/desc mismatch, defaulting padding to 0");
            (0, 0, 0, 0)
        }
    };
    let h_pad = left.saturating_add(right);
    let v_pad = top.saturating_add(bottom);
    let inner = Constraints {
        min_width: c.min_width.saturating_sub(h_pad),
        max_width: c.max_width.saturating_sub(h_pad),
        min_height: c.min_height.saturating_sub(v_pad),
        max_height: c.max_height.saturating_sub(v_pad),
    };
    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, inner),
        None => Size::default(),
    };
    let raw = Size {
        width: child_size.width.saturating_add(h_pad),
        height: child_size.height.saturating_add(v_pad),
    };
    c.constrain(raw)
}

pub(crate) fn paint_padding(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (top, _right, _bottom, left) = match &inst.last_desc {
        WidgetDescription::Padding {
            top,
            right,
            bottom,
            left,
            ..
        } => (*top, *right, *bottom, *left),
        _ => return,
    };
    let h_pad = left.saturating_add(_right);
    let v_pad = top.saturating_add(_bottom);
    let inner_w = rect.width.saturating_sub(h_pad);
    let inner_h = rect.height.saturating_sub(v_pad);
    if inner_w == 0 || inner_h == 0 {
        return;
    }
    if let Some(child) = inst.children.first_mut() {
        let inner = Rect {
            row: rect.row.saturating_add(top),
            col: rect.col.saturating_add(left),
            width: inner_w,
            height: inner_h,
        };
        paint(child, inner, out);
    }
}

pub(crate) fn layout_stack(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let inner = Constraints {
        min_width: 0,
        max_width: c.max_width,
        min_height: 0,
        max_height: c.max_height,
    };
    let mut max_w: u16 = 0;
    let mut max_h: u16 = 0;
    for child in inst.children.iter_mut() {
        let s = layout(child, inner);
        max_w = max_w.max(s.width);
        max_h = max_h.max(s.height);
    }
    c.constrain(Size {
        width: max_w,
        height: max_h,
    })
}

pub(crate) fn paint_stack(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    for child in inst.children.iter_mut() {
        // All children share the stack's full rect; later children paint
        // on top of earlier ones (no compositing — last writer wins).
        let s = child.layout.size;
        let child_rect = Rect {
            row: rect.row,
            col: rect.col,
            width: s.width.min(rect.width),
            height: s.height.min(rect.height),
        };
        paint(child, child_rect, out);
    }
}

pub(crate) fn layout_constrained(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (min_w, max_w, min_h, max_h) = match &inst.last_desc {
        WidgetDescription::Constrained {
            min_width,
            max_width,
            min_height,
            max_height,
            ..
        } => (*min_width, *max_width, *min_height, *max_height),
        _ => {
            tracing::warn!("layout_constrained: kind/desc mismatch, using unconstrained defaults");
            (None, None, None, None)
        }
    };
    // Intersect requested bounds with parent's. `nil` requested fields
    // fall through to the parent's bound.
    let inner = Constraints {
        min_width: min_w.unwrap_or(c.min_width).max(c.min_width),
        max_width: max_w.unwrap_or(c.max_width).min(c.max_width),
        min_height: min_h.unwrap_or(c.min_height).max(c.min_height),
        max_height: max_h.unwrap_or(c.max_height).min(c.max_height),
    };
    // Guard against inverted bounds (user requested min > parent max).
    let inner = Constraints {
        min_width: inner.min_width.min(inner.max_width),
        max_width: inner.max_width.max(inner.min_width),
        min_height: inner.min_height.min(inner.max_height),
        max_height: inner.max_height.max(inner.min_height),
    };
    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, inner),
        None => Size {
            width: inner.min_width,
            height: inner.min_height,
        },
    };
    c.constrain(child_size)
}

pub(crate) fn paint_passthrough(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    if let Some(child) = inst.children.first_mut() {
        let s = child.layout.size;
        let child_rect = Rect {
            row: rect.row,
            col: rect.col,
            width: s.width.min(rect.width),
            height: s.height.min(rect.height),
        };
        paint(child, child_rect, out);
    }
}

pub(crate) fn layout_align(inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Child gets loose constraints (0..max). Align fills its own slot at
    // the parent's max.
    let inner = Constraints {
        min_width: 0,
        max_width: c.max_width,
        min_height: 0,
        max_height: c.max_height,
    };
    if let Some(child) = inst.children.first_mut() {
        let _ = layout(child, inner);
    }
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

pub(crate) fn paint_align(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let alignment = match &inst.last_desc {
        WidgetDescription::Align { alignment, .. } => *alignment,
        _ => return,
    };
    let Some(child) = inst.children.first_mut() else {
        return;
    };
    let cs = child.layout.size;
    let cw = cs.width.min(rect.width);
    let ch = cs.height.min(rect.height);
    let (row_off, col_off) = align_offset(alignment, rect.width, rect.height, cw, ch);
    let child_rect = Rect {
        row: rect.row.saturating_add(row_off),
        col: rect.col.saturating_add(col_off),
        width: cw,
        height: ch,
    };
    paint(child, child_rect, out);
}

/// Compute (row_offset, col_offset) of a `(child_w × child_h)` box inside
/// a `(parent_w × parent_h)` rect, per [`Alignment`]. Saturates to zero
/// when the child is bigger than the parent (paint then clips).
pub(crate) fn align_offset(
    a: Alignment,
    parent_w: u16,
    parent_h: u16,
    cw: u16,
    ch: u16,
) -> (u16, u16) {
    let h_extra = parent_w.saturating_sub(cw);
    let v_extra = parent_h.saturating_sub(ch);
    let (row_frac, col_frac) = match a {
        Alignment::TopLeft => (0, 0),
        Alignment::Top => (0, h_extra / 2),
        Alignment::TopRight => (0, h_extra),
        Alignment::Left => (v_extra / 2, 0),
        Alignment::Center => (v_extra / 2, h_extra / 2),
        Alignment::Right => (v_extra / 2, h_extra),
        Alignment::BottomLeft => (v_extra, 0),
        Alignment::Bottom => (v_extra, h_extra / 2),
        Alignment::BottomRight => (v_extra, h_extra),
    };
    (row_frac, col_frac)
}

pub(crate) fn layout_anchored(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (width, height) = match &inst.last_desc {
        WidgetDescription::Anchored { width, height, .. } => (*width, *height),
        _ => {
            tracing::warn!(
                "layout_anchored: kind/desc mismatch, defaulting to intrinsic dimensions"
            );
            (Dimension::Intrinsic, Dimension::Intrinsic)
        }
    };

    // Resolve fixed/percent dimensions up-front against the parent's max.
    // `Intrinsic` is left unresolved here; we ask the child to lay itself
    // out under loose bounds and read its measured size.
    let resolved_w = resolve_dimension(width, c.max_width);
    let resolved_h = resolve_dimension(height, c.max_height);

    let child_constraints = Constraints {
        min_width: resolved_w.unwrap_or(0),
        max_width: resolved_w.unwrap_or(c.max_width),
        min_height: resolved_h.unwrap_or(0),
        max_height: resolved_h.unwrap_or(c.max_height),
    };

    let child_size = match inst.children.first_mut() {
        Some(child) => layout(child, child_constraints),
        None => Size::default(),
    };

    // Final child size: explicit dim wins over measured size; clamp to parent.
    let final_w = resolved_w.unwrap_or(child_size.width).min(c.max_width);
    let final_h = resolved_h.unwrap_or(child_size.height).min(c.max_height);
    inst.layout.anchored_child_size = Some(Size {
        width: final_w,
        height: final_h,
    });

    // Anchored claims all available space — paint the child within.
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

pub(crate) fn paint_anchored(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (anchor, offset_x, offset_y) = match &inst.last_desc {
        WidgetDescription::Anchored {
            anchor,
            offset_x,
            offset_y,
            ..
        } => (*anchor, *offset_x, *offset_y),
        _ => return,
    };
    let anchored_child_size = inst.layout.anchored_child_size;
    let Some(child) = inst.children.first_mut() else {
        return;
    };
    let child_size = anchored_child_size.unwrap_or(child.layout.size);
    let cw = child_size.width.min(rect.width);
    let ch = child_size.height.min(rect.height);
    if cw == 0 || ch == 0 {
        return;
    }
    let (row, col) = anchor_position(anchor, rect.width, rect.height, cw, ch, offset_x, offset_y);
    let max_col = rect.width.saturating_sub(cw);
    let max_row = rect.height.saturating_sub(ch);
    let row = row.min(max_row);
    let col = col.min(max_col);
    let child_rect = Rect {
        row: rect.row.saturating_add(row),
        col: rect.col.saturating_add(col),
        width: cw,
        height: ch,
    };
    paint(child, child_rect, out);
}

/// Resolve a [`Dimension`] against `axis_max`. Returns `None` for
/// `Intrinsic`, which signals the caller to fall back to the child's
/// measured size.
pub(crate) fn resolve_dimension(d: Dimension, axis_max: u16) -> Option<u16> {
    match d {
        Dimension::Intrinsic => None,
        Dimension::Cells(n) => Some(n.min(axis_max)),
        Dimension::Percent(p) => Some(((axis_max as u32 * p as u32) / 100) as u16),
    }
}

/// Compute the child's `(row, col)` inside the parent rect for the given
/// anchor, then apply the cell offset. Negative offsets shift toward the
/// origin and saturate at zero.
pub(crate) fn anchor_position(
    a: Anchor,
    parent_w: u16,
    parent_h: u16,
    cw: u16,
    ch: u16,
    offset_x: i16,
    offset_y: i16,
) -> (u16, u16) {
    let h_extra = parent_w.saturating_sub(cw);
    let v_extra = parent_h.saturating_sub(ch);
    let (base_row, base_col) = match a {
        Anchor::TopLeft => (0u16, 0u16),
        Anchor::Top => (0, h_extra / 2),
        Anchor::TopRight => (0, h_extra),
        Anchor::Left => (v_extra / 2, 0),
        Anchor::Center => (v_extra / 2, h_extra / 2),
        Anchor::Right => (v_extra / 2, h_extra),
        Anchor::BottomLeft => (v_extra, 0),
        Anchor::Bottom => (v_extra, h_extra / 2),
        Anchor::BottomRight => (v_extra, h_extra),
    };
    let row = apply_offset(base_row, offset_y);
    let col = apply_offset(base_col, offset_x);
    (row, col)
}

pub(crate) fn apply_offset(base: u16, delta: i16) -> u16 {
    if delta >= 0 {
        base.saturating_add(delta as u16)
    } else {
        base.saturating_sub(delta.unsigned_abs())
    }
}

#[cfg(test)]
mod tests;
