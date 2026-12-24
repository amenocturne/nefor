//! Finding a mounted widget: by its key, by its focus, or by a cell of the
//! screen. The result is the path of child indices from the root.

use crate::desc::WidgetDescription;
use crate::instance::{InstanceKind, WidgetInstance};
use crate::layout::Rect;

pub(crate) fn find_path(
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

pub(crate) fn find_widget_by_key(root: &WidgetInstance, key: &str) -> Option<Vec<usize>> {
    find_path(root, &|inst| inst.last_desc.user_key() == Some(key))
}

pub(crate) fn find_scrollable_by_key(root: &WidgetInstance, key: &str) -> Option<Vec<usize>> {
    find_path(root, &|inst| {
        matches!(inst.kind(), InstanceKind::Scrollable) && inst.last_desc.user_key() == Some(key)
    })
}

/// Walk the instance tree depth-first and return the path (sequence of
/// child indices from the root) to the first text_input whose
/// description carries `focused = true`. Logs a `tracing::warn!` for
/// every additional focused text_input encountered.
pub fn find_focused_path(root: &WidgetInstance) -> Option<Vec<usize>> {
    let mut path = Vec::new();
    let mut found: Option<Vec<usize>> = None;
    let mut extras = 0usize;
    walk_focused(root, &mut path, &mut found, &mut extras);
    if extras > 0 {
        tracing::warn!(
            extras,
            "multiple text_inputs declared focused = true; first by tree order wins"
        );
    }
    found
}

pub(crate) fn walk_focused(
    inst: &WidgetInstance,
    path: &mut Vec<usize>,
    found: &mut Option<Vec<usize>>,
    extras: &mut usize,
) {
    if matches!(inst.kind(), InstanceKind::TextInput) {
        if let WidgetDescription::TextInput { focused, key, .. } = &inst.last_desc {
            if *focused && key.is_some() {
                if found.is_none() {
                    *found = Some(path.clone());
                } else {
                    *extras += 1;
                }
            }
        }
    }
    for (i, child) in inst.children.iter().enumerate() {
        path.push(i);
        walk_focused(child, path, found, extras);
        path.pop();
    }
}

/// Reach into the tree following `path` and return a mutable reference
/// to the targeted instance.
pub fn instance_at_path<'a>(
    root: &'a mut WidgetInstance,
    path: &[usize],
) -> Option<&'a mut WidgetInstance> {
    let mut cur: &mut WidgetInstance = root;
    for &i in path {
        let child = cur.children.get_mut(i)?;
        cur = child;
    }
    Some(cur)
}

/// Walk the instance tree depth-first and return the deepest user key
/// under `(x, y)`. Returns `None` when the coord falls outside every
/// painted rect, or when the deepest enclosing instance has no user
/// key (per spec, only keyed primitives surface as `target_key`).
pub fn hit_test(root: &WidgetInstance, x: u16, y: u16) -> Option<String> {
    let mut deepest: Option<String> = None;
    walk_hit(root, x, y, &mut deepest);
    deepest
}

pub(crate) fn walk_hit(inst: &WidgetInstance, x: u16, y: u16, out: &mut Option<String>) {
    let Some(rect) = inst.layout.painted_rect else {
        return;
    };
    if !rect_contains(&rect, x, y) {
        return;
    }
    // Update the deepest match before recursing — children below will
    // overwrite if they also contain the coord. Only keyed instances
    // contribute (per spec).
    if let Some(k) = inst.last_desc.user_key() {
        *out = Some(k.to_string());
    }
    for child in inst.children.iter() {
        walk_hit(child, x, y, out);
    }
}

pub(crate) fn rect_contains(rect: &Rect, x: u16, y: u16) -> bool {
    let x_in = x >= rect.col && x < rect.col.saturating_add(rect.width);
    let y_in = y >= rect.row && y < rect.row.saturating_add(rect.height);
    x_in && y_in
}

/// Walk the instance tree depth-first and return the **path** (sequence
/// of child indices from the root) to the deepest `scrollable` whose
/// painted rect contains `(x, y)`. `None` means no scrollable is under
/// the cursor. The caller follows the path with `instance_at_path` to get
/// a mutable handle (the borrow shape mirrors `input_router::route_key`).
pub fn find_scrollable_path(root: &WidgetInstance, x: u16, y: u16) -> Option<Vec<usize>> {
    let mut path: Vec<usize> = Vec::new();
    let mut deepest: Option<Vec<usize>> = None;
    walk_scrollable(root, x, y, &mut path, &mut deepest);
    deepest
}

pub(crate) fn walk_scrollable(
    inst: &WidgetInstance,
    x: u16,
    y: u16,
    path: &mut Vec<usize>,
    out: &mut Option<Vec<usize>>,
) {
    let Some(rect) = inst.layout.painted_rect else {
        return;
    };
    if !rect_contains(&rect, x, y) {
        return;
    }
    if matches!(inst.kind(), InstanceKind::Scrollable) {
        *out = Some(path.clone());
    }
    for (i, child) in inst.children.iter().enumerate() {
        path.push(i);
        walk_scrollable(child, x, y, path, out);
        path.pop();
    }
}

/// Walk the instance tree depth-first and return the **path** to a
/// focused multi-line text_input whose painted rect contains `(x, y)`.
/// Used by the wheel-on-prompt scroll path: the engine routes a wheel
/// notch into the input's `scroll_y` instead of bubbling through to a
/// scrollable below or to Lua.
///
/// Why "focused multi-line": single-line inputs have no row count to
/// scroll through (horizontal scroll only); unfocused multi-line inputs
/// belong to other surfaces (e.g. an inactive composer in a multi-pane
/// future). Letting either case absorb the wheel would surprise the
/// user — fall through to the existing scrollable / bubble path.
pub fn find_focused_multiline_text_input_path(
    root: &WidgetInstance,
    x: u16,
    y: u16,
) -> Option<Vec<usize>> {
    let mut path: Vec<usize> = Vec::new();
    let mut found: Option<Vec<usize>> = None;
    walk_focused_multiline_text_input(root, x, y, &mut path, &mut found);
    found
}

pub(crate) fn walk_focused_multiline_text_input(
    inst: &WidgetInstance,
    x: u16,
    y: u16,
    path: &mut Vec<usize>,
    out: &mut Option<Vec<usize>>,
) {
    let Some(rect) = inst.layout.painted_rect else {
        return;
    };
    if !rect_contains(&rect, x, y) {
        return;
    }
    if matches!(inst.kind(), InstanceKind::TextInput) {
        if let WidgetDescription::TextInput {
            focused, max_lines, ..
        } = &inst.last_desc
        {
            if *focused && *max_lines > 1 {
                *out = Some(path.clone());
                // Don't recurse further — text_input is a leaf in
                // practice, but a defensive early-return matches the
                // single-text_input contract.
                return;
            }
        }
    }
    for (i, child) in inst.children.iter().enumerate() {
        path.push(i);
        walk_focused_multiline_text_input(child, x, y, path, out);
        path.pop();
    }
}

/// Walk the tree depth-first and return the path to the deepest
/// `selectable = true` widget whose painted rect contains `(x, y)`.
/// Used by the engine's drag-to-select gate: only `selectable` widgets
/// may originate a selection.
///
/// `selectable` is currently scoped to `tui.scrollable` (the only widget
/// that exposes the property in v1). Adding it to other widget variants
/// later means extending the matcher here; the engine path doesn't
/// otherwise depend on the kind.
pub fn find_selectable_path(root: &WidgetInstance, x: u16, y: u16) -> Option<Vec<usize>> {
    let mut path: Vec<usize> = Vec::new();
    let mut deepest: Option<Vec<usize>> = None;
    walk_selectable(root, x, y, &mut path, &mut deepest);
    deepest
}

pub(crate) fn walk_selectable(
    inst: &WidgetInstance,
    x: u16,
    y: u16,
    path: &mut Vec<usize>,
    out: &mut Option<Vec<usize>>,
) {
    let Some(rect) = inst.layout.painted_rect else {
        return;
    };
    if !rect_contains(&rect, x, y) {
        return;
    }
    if is_selectable(&inst.last_desc) {
        *out = Some(path.clone());
    }
    for (i, child) in inst.children.iter().enumerate() {
        path.push(i);
        walk_selectable(child, x, y, path, out);
        path.pop();
    }
}

/// Whether a widget description carries `selectable = true`. Single
/// extension point: adding the property to a new widget variant means
/// touching this matcher plus the relevant `parse_*` path.
///
/// Currently:
/// - `Scrollable { selectable: true }` — chat transcripts and the like.
/// - `Column { selectable: true }` — non-scrolling read-output panels
///   (sidebar, status block).
/// - `TextInput { selectable: true }` — the prompt input; selection
///   here is the transcript-style mouse copy mechanism, distinct from
///   the input's internal editing-cursor state.
pub fn is_selectable(desc: &WidgetDescription) -> bool {
    matches!(
        desc,
        WidgetDescription::Scrollable {
            selectable: true,
            ..
        } | WidgetDescription::Column {
            selectable: true,
            ..
        } | WidgetDescription::TextInput {
            selectable: true,
            ..
        }
    )
}

#[cfg(test)]
mod tests;
