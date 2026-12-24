use super::*;
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use nefor_tui::mouse::from_crossterm;

fn keyed(key: &str, widget: Value) -> Value {
    with(widget, json!({"key": key}))
}

fn selectable(key: &str, widget: Value) -> Value {
    with(keyed(key, widget), json!({"selectable": true}))
}

#[test]
fn a_click_names_the_innermost_widget_with_a_key() {
    let popup = json!({"kind": "anchored", "anchor": "center", "offset_x": 0, "offset_y": 0,
        "width": "intrinsic", "height": "intrinsic", "child": keyed("popup", text("X"))});
    let panel = keyed(
        "panel",
        column([keyed("title", text("title")), text("plain")]),
    );
    let view = json!({"kind": "stack", "children": [panel, popup]});
    let mut screen = Screen::with(11, 5, view);
    for ((x, y), expected) in [
        ((0, 0), Some("title")),
        ((0, 1), Some("panel")),
        ((5, 2), Some("popup")),
        ((0, 4), None),
        ((0, 9), None),
    ] {
        screen.mouse(MouseKind::Click, "left", x, y);
        assert_eq!(
            screen.inputs()[0]["target_key"].as_str(),
            expected,
            "{x} {y}"
        );
    }
}

/// `above`, and below it a list that is scrolled by two of its rows.
fn scrolled(width: u16, height: u16, above: Value, content: Value) -> Screen {
    let mut screen = Screen::with(width, height, column([above, list("list", content)]));
    screen.send(json!({"kind": "scroll_to", "key": "list", "y": 2}));
    screen
}

#[test]
fn a_click_in_a_scrolled_list_names_the_row_that_is_seen() {
    let rows = (0..9).map(|at| keyed(&format!("row {at}"), text(&format!("row {at}"))));
    let rows = json!({"kind": "padding", "left": 2, "right": 0, "top": 0, "bottom": 0,
        "child": column(rows)});
    let mut screen = scrolled(12, 4, text("title"), rows);
    assert_eq!(screen.shown(), "title\n  row 2\n  row 3\n  row 4");
    for ((x, y), expected) in [((2, 1), "row 2"), ((2, 3), "row 4"), ((0, 1), "list")] {
        screen.mouse(MouseKind::Click, "left", x, y);
        let click = screen.inputs().pop().unwrap();
        assert_eq!(click["target_key"], expected, "{x} {y}");
    }
}

#[test]
fn text_is_selected_in_a_widget_that_a_list_shows_a_part_of() {
    let panel = selectable("panel", lines(4));
    let content = column([text("first"), panel, text("last")]);
    let mut screen = scrolled(8, 3, text("title"), content);
    assert_eq!(screen.shown(), "title\nline 1\nline 2");
    screen.mouse(MouseKind::Click, "left", 5, 1);
    let bytes = screen.mouse(MouseKind::Drag, "left", 3, 2);
    assert!(bytes.contains("line \x1b[0;7m1  "), "{bytes:?}");
    assert!(bytes.contains("\x1b[0;7mline\x1b[0m 2"), "{bytes:?}");
    screen.mouse(MouseKind::Up, "left", 3, 2);
    assert_eq!(screen.inputs().pop().unwrap()["selected_text"], "1\nline");
    // It is copied also when the list has moved on.
    screen.mouse(MouseKind::Click, "left", 0, 1);
    screen.mouse(MouseKind::Drag, "left", 5, 1);
    screen.send(json!({"kind": "scroll_to", "key": "list", "y": 0}));
    screen.resize(8, 2);
    screen.mouse(MouseKind::Up, "left", 5, 1);
    assert_eq!(screen.inputs().pop().unwrap()["selected_text"], "line 1");
}

#[test]
fn the_wheel_scrolls_the_innermost_list_under_it() {
    let inner = json!({"kind": "constrained", "max_height": 4, "child": list("inner", lines(30))});
    let outer = list("outer", column([inner, lines(30)]));
    let mut screen = Screen::with(20, 8, column([text("title"), outer]));
    for (y, key) in [(2, Some("inner")), (6, Some("outer")), (0, None)] {
        screen.wheel("down", 1, y);
        let wheel = &screen.inputs()[0];
        assert_eq!(wheel["target_key"].as_str(), key);
        assert_eq!(wheel.get("scroll_y").is_some(), key.is_some());
    }
}

#[test]
fn a_drag_copies_the_text_it_covers() {
    let view = selectable(
        "panel",
        column([text("one two"), text("three"), text("four  five")]),
    );
    let mut screen = Screen::with(12, 3, view);
    assert_eq!(screen.select((4, 0), (6, 0)).unwrap(), "two");
    assert_eq!(screen.select((4, 0), (3, 2)).unwrap(), "two\nthree\nfour");
    assert_eq!(screen.select((3, 2), (4, 0)).unwrap(), "two\nthree\nfour");
    // From the second half of a wide character to the first half of another.
    let wide = selectable("panel", column([text("a你好📄b")]));
    let mut wide = Screen::with(12, 1, wide);
    assert_eq!(wide.select((2, 0), (5, 0)).unwrap(), "你好📄");
    // A click alone selects nothing.
    screen.mouse(MouseKind::Click, "left", 1, 1);
    screen.mouse(MouseKind::Up, "left", 1, 1);
    assert!(screen.inputs()[1].get("selected_text").is_none());
}

#[test]
fn a_selection_is_shown_and_stays_in_its_widget() {
    let panel = |key, content| expanded(1, selectable(key, column([text(content)])));
    let mut screen = Screen::with(8, 1, row([panel("left", "abcd"), panel("right", "wxyz")]));
    screen.mouse(MouseKind::Click, "left", 1, 0);
    let bytes = screen.mouse(MouseKind::Drag, "left", 7, 0);
    assert!(
        bytes.contains("\x1b[0ma\x1b[0;7mbcd\x1b[0mwxyz"),
        "{bytes:?}"
    );
    let bytes = screen.mouse(MouseKind::Up, "left", 7, 0);
    assert!(bytes.contains("\x1b[0mabcdwxyz"), "{bytes:?}");
    assert_eq!(screen.inputs()[1]["selected_text"], "bcd");
}

#[test]
fn a_selection_moves_with_the_list_it_is_in() {
    let mut screen = Screen::with(6, 4, list("list", lines(9)));
    screen.mouse(MouseKind::Click, "left", 2, 1);
    screen.mouse(MouseKind::Drag, "left", 3, 2);
    screen.send(json!({"kind": "scroll_by", "key": "list", "delta": 1}));
    let bytes = screen.resize(7, 4);
    assert!(bytes.contains("li\x1b[0;7mne 1 \x1b[0m"), "{bytes:?}");
    assert!(bytes.contains("\x1b[0;7mline\x1b[0m 2"), "{bytes:?}");
    assert_eq!(bytes.matches("\x1b[0;7m").count(), 2, "{bytes:?}");
}

#[test]
fn a_link_is_followed_by_a_click_on_any_row_of_it() {
    let link =
        json!({"kind": "markdown", "source": "see [click here](docs/a.md) now", "wrap": "word"});
    let mut screen = Screen::with(10, 3, link);
    assert_eq!(screen.shown(), "see click\nhere now");
    let mut link = |down: (u16, u16), up: (u16, u16)| {
        screen.mouse(MouseKind::Click, "left", down.0, down.1);
        screen.mouse(MouseKind::Up, "left", up.0, up.1);
        screen.inputs()[1]["link"].as_str().map(str::to_owned)
    };
    assert_eq!(link((4, 0), (4, 0)).as_deref(), Some("docs/a.md"));
    assert_eq!(link((4, 0), (0, 1)).as_deref(), Some("docs/a.md"));
    assert_eq!(link((0, 0), (0, 0)), None);
    assert_eq!(link((4, 0), (0, 0)), None);
}

#[test]
fn terminal_events_that_say_nothing_are_left_out() {
    let event = |kind| {
        from_crossterm(&MouseEvent {
            kind,
            column: 4,
            row: 2,
            modifiers: KeyModifiers::SHIFT,
        })
    };
    for (kind, expected) in [
        (
            MouseEventKind::Down(MouseButton::Left),
            (MouseKind::Click, "left"),
        ),
        (
            MouseEventKind::Drag(MouseButton::Left),
            (MouseKind::Drag, "left"),
        ),
        (
            MouseEventKind::Up(MouseButton::Middle),
            (MouseKind::Up, "middle"),
        ),
        (MouseEventKind::ScrollUp, (MouseKind::Wheel, "up")),
        (MouseEventKind::ScrollDown, (MouseKind::Wheel, "down")),
    ] {
        let message = event(kind).unwrap();
        assert_eq!((message.kind, message.button.unwrap()), expected);
        assert_eq!((message.x, message.y, message.mods), (4, 2, vec!["shift"]));
    }
    assert!(event(MouseEventKind::Moved).is_none());
    assert!(event(MouseEventKind::Drag(MouseButton::Right)).is_none());
}
