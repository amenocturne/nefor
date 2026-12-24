use super::*;
use crate::desc::{Anchor, Dimension, WidgetDescription, WrapMode};
use crate::layout::layout_and_paint;
use crate::reconciler::Reconciler;
use crate::render::FrameBuffer;
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn text(content: &str, key: Option<&str>) -> WidgetDescription {
    WidgetDescription::Text {
        content: content.into(),
        style: None,
        wrap: WrapMode::Word,
        key: key.map(|s| s.into()),
    }
}

fn column(children: Vec<WidgetDescription>, key: Option<&str>) -> WidgetDescription {
    WidgetDescription::Column {
        children,
        gap: 0,
        key: key.map(|s| s.into()),
        selectable: false,
    }
}

fn padding(child: WidgetDescription, value: u16, key: Option<&str>) -> WidgetDescription {
    WidgetDescription::Padding {
        top: value,
        right: value,
        bottom: value,
        left: value,
        child: Box::new(child),
        key: key.map(|s| s.into()),
    }
}

fn render_tree(desc: WidgetDescription, w: u16, h: u16) -> Reconciler {
    let mut r = Reconciler::new();
    r.reconcile(desc);
    let mut buf = FrameBuffer::new(w, h);
    let root = r.root.as_mut().unwrap();
    layout_and_paint(root, w, h, &mut buf);
    r
}

#[test]
fn from_crossterm_classifies_click_and_wheel() {
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: 2,
        modifiers: KeyModifiers::NONE,
    };
    let m = from_crossterm(&click).expect("click");
    assert_eq!(m.kind, MouseKind::Click);
    assert_eq!(m.button, Some("left"));
    assert_eq!(m.x, 4);
    assert_eq!(m.y, 2);

    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::SHIFT,
    };
    let m = from_crossterm(&wheel).expect("wheel");
    assert_eq!(m.kind, MouseKind::Wheel);
    assert_eq!(m.button, Some("down"));
    assert_eq!(m.mods, vec!["shift"]);
}

#[test]
fn from_crossterm_drops_uninteresting() {
    let evt = MouseEvent {
        kind: MouseEventKind::Moved,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(from_crossterm(&evt).is_none());
}

#[test]
fn from_crossterm_surfaces_left_drag_and_up() {
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 7,
        row: 3,
        modifiers: KeyModifiers::NONE,
    };
    let m = from_crossterm(&drag).expect("drag");
    assert_eq!(m.kind, MouseKind::Drag);
    assert_eq!(m.x, 7);
    assert_eq!(m.y, 3);

    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 9,
        row: 4,
        modifiers: KeyModifiers::NONE,
    };
    let m = from_crossterm(&up).expect("up");
    assert_eq!(m.kind, MouseKind::Up);
    assert_eq!(m.x, 9);
    assert_eq!(m.y, 4);
}

#[test]
fn from_crossterm_reports_non_left_release_but_not_drag() {
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Right),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    assert!(from_crossterm(&drag).is_none());
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Middle),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    let release = from_crossterm(&up).expect("release");
    assert_eq!(release.kind, MouseKind::Up);
    assert_eq!(release.button, Some("middle"));
}

#[test]
fn selection_range_row_span_single_row() {
    let r = SelectionRange::normalised((2, 1), (5, 1));
    assert_eq!(r.row_span(0, 10), None);
    assert_eq!(r.row_span(1, 10), Some((2, 5)));
    assert_eq!(r.row_span(2, 10), None);
}

#[test]
fn selection_range_row_span_multi_row_line_flow() {
    // start (4, 1), end (3, 3) — 3 rows total.
    let r = SelectionRange::normalised((4, 1), (3, 3));
    // First row: from start_col to end-of-line.
    assert_eq!(r.row_span(1, 10), Some((4, 9)));
    // Middle row: full width.
    assert_eq!(r.row_span(2, 10), Some((0, 9)));
    // Last row: from start-of-line to end_col.
    assert_eq!(r.row_span(3, 10), Some((0, 3)));
    // Outside: None.
    assert_eq!(r.row_span(0, 10), None);
    assert_eq!(r.row_span(4, 10), None);
}

#[test]
fn selection_range_normalises_reverse_drag() {
    // Drag from (8, 4) up to (2, 1) — should normalise so start
    // comes first in reading order.
    let r = SelectionRange::normalised((8, 4), (2, 1));
    assert_eq!(r.start_row, 1);
    assert_eq!(r.end_row, 4);
    assert_eq!(r.start_col, 2);
    assert_eq!(r.end_col, 8);
}

#[test]
fn hit_test_returns_deepest_keyed_match() {
    // column { padding(value=1) { text "abc" key="t" } key="col" }
    // root rect 10×3, padding shrinks to 8×1 inner, text occupies (1,1..4).
    let r = render_tree(
        column(
            vec![padding(text("abc", Some("t")), 1, Some("pad"))],
            Some("col"),
        ),
        10,
        3,
    );
    let root = r.root.as_ref().unwrap();
    // At (1, 1) inside the padded text — deepest user key is "t".
    assert_eq!(hit_test(root, 1, 1), Some("t".into()));
}

#[test]
fn hit_test_falls_through_unkeyed_to_parent() {
    // padding has key, text does not → click on text returns "pad".
    let r = render_tree(padding(text("abc", None), 1, Some("pad")), 10, 3);
    let root = r.root.as_ref().unwrap();
    assert_eq!(hit_test(root, 1, 1), Some("pad".into()));
}

#[test]
fn hit_test_outside_rect_returns_none() {
    let r = render_tree(text("ab", Some("t")), 10, 3);
    let root = r.root.as_ref().unwrap();
    // y = 5 is outside the 3-row buffer.
    assert_eq!(hit_test(root, 0, 5), None);
}

#[test]
fn hit_test_returns_none_when_no_keyed_ancestor() {
    let r = render_tree(text("ab", None), 10, 3);
    let root = r.root.as_ref().unwrap();
    assert_eq!(hit_test(root, 0, 0), None);
}

#[test]
fn hit_test_resolves_through_anchored_overlay() {
    // anchored center { text "X" key="popup" } over a 11×3 frame.
    let desc = WidgetDescription::Anchored {
        anchor: Anchor::Center,
        offset_x: 0,
        offset_y: 0,
        width: Dimension::Intrinsic,
        height: Dimension::Intrinsic,
        child: Box::new(text("X", Some("popup"))),
        key: None,
    };
    let r = render_tree(desc, 11, 3);
    let root = r.root.as_ref().unwrap();
    // Anchored center: child at (1, 5).
    assert_eq!(hit_test(root, 5, 1), Some("popup".into()));
}

fn scrollable_desc(child: WidgetDescription, key: &str) -> WidgetDescription {
    WidgetDescription::Scrollable {
        key: Some(key.into()),
        child: Box::new(child),
        stick_to: None,
        on_scroll: None,
        scrollbar: crate::scrollable::ScrollbarMode::Auto,
        style: None,
        selectable: false,
    }
}

#[test]
fn find_scrollable_path_returns_path_when_cursor_inside() {
    // column { scrollable { text("longish") }, text("trailer") }
    let kids: Vec<_> = (0..15).map(|i| text(&format!("l{i}"), None)).collect();
    let s = scrollable_desc(column(kids, None), "transcript");
    let layout_tree = column(vec![s, text("trailer", None)], None);
    let r = render_tree(layout_tree, 20, 6);
    let root = r.root.as_ref().unwrap();
    // (x=2, y=2) lands inside the scrollable's first 5 rows.
    let path = find_scrollable_path(root, 2, 2).expect("scrollable under cursor");
    // `instance_at_path` retrieves the scrollable instance.
    let mut r2 = r;
    let inst = instance_at_path(r2.root.as_mut().unwrap(), &path).expect("walk path");
    assert_eq!(inst.last_desc.user_key(), Some("transcript"));
}

#[test]
fn find_scrollable_path_returns_none_when_cursor_outside() {
    // Single text at the root: no scrollable in tree.
    let r = render_tree(text("hello", Some("t")), 10, 3);
    let root = r.root.as_ref().unwrap();
    assert!(find_scrollable_path(root, 0, 0).is_none());
}

#[test]
fn find_scrollable_path_picks_deepest_when_nested() {
    // Outer scrollable wraps an inner scrollable. The deepest hit
    // wins so wheel events scroll the closest container under the
    // cursor.
    let inner_kids: Vec<_> = (0..30).map(|i| text(&format!("i{i}"), None)).collect();
    let inner = scrollable_desc(column(inner_kids, None), "inner");
    let outer = scrollable_desc(inner, "outer");
    let r = render_tree(outer, 20, 6);
    let root = r.root.as_ref().unwrap();
    let path = find_scrollable_path(root, 1, 1).expect("path");
    let mut r2 = r;
    let inst = instance_at_path(r2.root.as_mut().unwrap(), &path).expect("walk");
    assert_eq!(inst.last_desc.user_key(), Some("inner"));
}
