use super::*;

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
