//! Finding a mounted widget.

use crate::instance::WidgetInstance;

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
    let mut children = inst.children.iter().rev();
    children
        .find_map(|child| find_at(child, (x, y), matches))
        .or_else(|| matches(inst).then_some(inst))
}

pub(crate) fn find_at_mut<'a>(
    root: &'a mut WidgetInstance,
    cell: (u16, u16),
    matches: &impl Fn(&WidgetInstance) -> bool,
) -> Option<&'a mut WidgetInstance> {
    let found: *const WidgetInstance = find_at(root, cell, matches)?;
    find_mut(root, &|inst| std::ptr::eq(inst, found))
}
