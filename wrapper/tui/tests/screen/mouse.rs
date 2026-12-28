use super::*;

fn panel(key: &str, child: Value) -> Value {
    with(column([child]), json!({"key": key, "selectable": true}))
}

#[test]
fn the_wheel_scrolls_the_list_on_top_under_it() {
    let below = json!({"kind": "anchored", "height": {"cells": 3}, "child": panel("popup", list(lines(30)))});
    let transcript = with(list(lines(30)), json!({"key": "transcript"}));
    let view = json!({"kind": "stack", "children": [transcript, below]});
    let mut screen = Screen::with(20, 8, column([text("title"), expanded(1, view)]));
    for (y, key) in [
        (1, Some("transcript")),
        (3, Some("list")),
        (6, Some("transcript")),
        (0, None),
    ] {
        screen.mouse(WHEEL_DOWN, 1, y);
        let wheel = &screen.inputs()[0];
        assert_eq!(wheel["kind"], "mouse.wheel");
        assert_eq!(wheel["target_key"].as_str(), key);
    }
    screen.mouse(WHEEL_DOWN, 1, 3);
    let place = json!({"kind": "mouse.wheel", "target_key": "list",
        "scroll_y": 6, "scroll_y_max": 27, "viewport_height": 3});
    assert_eq!(screen.inputs(), [place]);
}

#[test]
fn a_drag_copies_the_text_it_covers() {
    let view = panel("panel", text("one two\nthree\nfour  five"));
    let mut screen = Screen::with(12, 3, view);
    assert_eq!(screen.select((4, 0), (6, 0)).unwrap(), "two");
    assert_eq!(screen.select((4, 0), (3, 2)).unwrap(), "two\nthree\nfour");
    assert_eq!(screen.select((3, 2), (4, 0)).unwrap(), "two\nthree\nfour");
    // From the second half of a wide character to the first half of another.
    let mut wide = Screen::with(12, 1, panel("panel", text("a你好📄b")));
    assert_eq!(wide.select((2, 0), (5, 0)).unwrap(), "你好📄");
    // A click alone selects nothing.
    screen.mouse(DOWN, 1, 1);
    assert_eq!(screen.release((1, 1)), None);
}

#[test]
fn a_selection_is_shown_and_stays_in_its_widget() {
    let panel = |key, content| expanded(1, panel(key, text(content)));
    let mut screen = Screen::with(8, 1, row([panel("left", "abcd"), panel("right", "wxyz")]));
    screen.mouse(DOWN, 1, 0);
    let bytes = screen.mouse(DRAG, 7, 0);
    assert!(
        bytes.contains("\x1b[0ma\x1b[0;7mbcd\x1b[0mwxyz"),
        "{bytes:?}"
    );
    let bytes = screen.mouse(UP, 7, 0);
    assert!(bytes.contains("\x1b[0mabcdwxyz"), "{bytes:?}");
    assert_eq!(screen.inputs()[1]["selected_text"], "bcd");
}

#[test]
fn a_selection_moves_with_the_list_it_is_in() {
    let mut screen = Screen::with(7, 4, list(lines(9)));
    screen.mouse(DOWN, 2, 1);
    screen.mouse(DRAG, 3, 2);
    screen.send(json!({"kind": "scroll_by", "key": "list", "delta": 1}));
    let bytes = screen.resize(8, 4);
    assert!(bytes.contains("li\x1b[0;7mne 1 █\x1b[0m"), "{bytes:?}");
    assert!(bytes.contains("\x1b[0;7mline\x1b[0m 2"), "{bytes:?}");
    assert_eq!(bytes.matches("\x1b[0;7m").count(), 2, "{bytes:?}");
}

#[test]
fn a_drag_past_the_edge_scrolls_and_copies_what_went_by() {
    for (first_row, from, to, copied) in [(0, (0, 2), (6, 7), 2..=15), (15, (6, 5), (0, 0), 7..=20)]
    {
        let rows = (0..30).map(|at| text(&format!("line {at:02}")));
        let mut screen = Screen::with(10, 8, list(column(rows)));
        screen.send(json!({"kind": "scroll_to", "key": "list", "y": first_row}));
        screen.mouse(DOWN, from.0, from.1);
        assert_eq!(screen.0.next_scroll(), None);
        screen.mouse(DRAG, to.0, to.1);
        for _ in 0..7 {
            assert!(screen.0.next_scroll().is_some());
            screen.0.scroll_selection();
        }
        let copied: Vec<_> = copied.map(|at| format!("line {at:02}")).collect();
        assert_eq!(screen.release(to).unwrap(), copied.join("\n"));
        assert_eq!(screen.0.next_scroll(), None);
    }
}

#[test]
fn a_link_is_followed_by_a_click_on_any_row_of_it() {
    let link = json!({"kind": "markdown", "source": "see [click here](docs/a.md) now"});
    let mut screen = Screen::with(10, 3, panel("panel", link));
    assert_eq!(screen.shown(), "see click\nhere now");
    let mut link = |down: (u16, u16), up: (u16, u16)| {
        screen.mouse(DOWN, down.0, down.1);
        screen.mouse(UP, up.0, up.1);
        let inputs = screen.inputs();
        assert_eq!(inputs[0], json!({"kind": "mouse.click"}));
        inputs[1]["link"].as_str().map(str::to_owned)
    };
    assert_eq!(link((4, 0), (4, 0)).as_deref(), Some("docs/a.md"));
    assert_eq!(link((4, 0), (0, 1)).as_deref(), Some("docs/a.md"));
    assert_eq!(link((0, 0), (0, 0)), None);
    assert_eq!(link((4, 0), (0, 0)), None);
    assert_eq!(link((0, 0), (4, 0)), None);
    // A click with a key held is for the terminal.
    screen.mouse(DOWN, 4, 0);
    screen.0.handle(Event::Mouse(MouseEvent {
        kind: UP,
        column: 4,
        row: 0,
        modifiers: KeyModifiers::CONTROL,
    }));
    assert_eq!(screen.inputs()[1]["link"], json!(null));
    // A drag selects its text instead.
    assert_eq!(screen.select((4, 0), (8, 0)).unwrap(), "click");
}
