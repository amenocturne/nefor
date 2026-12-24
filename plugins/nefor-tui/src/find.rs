//! Finding a mounted widget.

use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::Rect;

/// The first match in the order of the view.
pub(crate) fn find<'a>(
    inst: &'a WidgetInstance,
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<&'a WidgetInstance> {
    if matches(inst) {
        return Some(inst);
    }
    inst.children.iter().find_map(|child| find(child, matches))
}

pub(crate) fn find_mut<'a>(
    inst: &'a mut WidgetInstance,
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<&'a mut WidgetInstance> {
    if matches(inst) {
        return Some(inst);
    }
    let mut children = inst.children.iter_mut();
    children.find_map(|child| find_mut(child, matches))
}

/// The innermost match that is drawn at a cell of the screen. Of widgets that
/// overlap, it is the one on top.
pub(crate) fn find_at<'a>(
    inst: &'a WidgetInstance,
    (x, y): (u16, u16),
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<&'a WidgetInstance> {
    let rect = inst.painted?;
    if !rect.cols().contains(&x) || !rect.rows().contains(&y) {
        return None;
    }
    // What is in a list has its place among the rows of the content.
    let inside = match &inst.state {
        InstanceState::Scrollable(state) => (x - rect.col, y - rect.row + state.scroll_y),
        _ => (x, y),
    };
    let mut children = inst.children.iter().rev();
    children
        .find_map(|child| find_at(child, inside, matches))
        .or_else(|| matches(inst).then_some(inst))
}

/// The part of a widget that is on the screen.
#[derive(Clone, Copy)]
pub(crate) struct Visible {
    pub(crate) rect: Rect,
    /// Rows of the widget above that part, scrolled out of a list.
    pub(crate) above: u16,
}

/// The first match, as [`find`], where it is on the screen.
pub(crate) fn find_visible<'a>(
    inst: &'a WidgetInstance,
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<(&'a WidgetInstance, Visible)> {
    let rect = inst.painted?;
    if matches(inst) {
        return Some((inst, Visible { rect, above: 0 }));
    }
    let mut children = inst.children.iter();
    let (found, inner) = children.find_map(|child| find_visible(child, matches))?;
    let InstanceState::Scrollable(state) = &inst.state else {
        return Some((found, inner));
    };
    let first = inner.rect.row.max(state.scroll_y);
    let end = state.scroll_y.saturating_add(rect.height);
    let end = inner.rect.rows().end.min(end);
    if first >= end {
        return None;
    }
    let rect = Rect {
        row: rect.row + (first - state.scroll_y),
        col: rect.col + inner.rect.col,
        width: inner.rect.width,
        height: end - first,
    };
    let above = inner.above + (first - inner.rect.row);
    Some((found, Visible { rect, above }))
}

pub(crate) fn find_at_mut<'a>(
    root: &'a mut WidgetInstance,
    cell: (u16, u16),
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<&'a mut WidgetInstance> {
    let found: *const WidgetInstance = find_at(root, cell, matches)?;
    find_mut(root, &|inst| std::ptr::eq(inst, found))
}
