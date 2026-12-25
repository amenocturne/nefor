use super::prompt::prompt;
use super::*;

/// What is typed in an input stays while it is the same one, so it tells whether a widget is.
fn input(key: &str) -> Value {
    with(prompt(), json!({"key": key, "focused": false}))
}

fn set(screen: &mut Screen, key: &str, value: &str) {
    screen.send(json!({"kind": "set_value", "key": key, "value": value, "expected": ""}));
}

#[test]
fn a_widget_of_the_same_kind_and_key_stays_the_same() {
    let after = |new: Vec<Value>| {
        let mut screen = Screen::with(10, 4, column([input("a"), input("b")]));
        set(&mut screen, "a", "1");
        set(&mut screen, "b", "2");
        screen.view(column(new));
        screen.shown()
    };
    assert_eq!(after(vec![input("a"), input("b")]), "1\n2");
    assert_eq!(after(vec![input("b"), input("a")]), "2\n1");
    assert_eq!(
        after(vec![text("new"), input("a"), input("b")]),
        "new\n1\n2"
    );
    assert_eq!(after(vec![input("c"), input("b")]), "\n2");
    // One in another widget is another one.
    let inside = |key| with(column([input("a")]), json!({"key": key}));
    let mut screen = Screen::with(10, 4, column([inside("x"), text("-")]));
    set(&mut screen, "a", "1");
    screen.view(column([inside("x"), text("+")]));
    assert_eq!(screen.shown(), "1\n+");
    screen.view(column([inside("y"), text("+")]));
    assert_eq!(screen.shown(), "\n+");
}

#[test]
fn a_widget_takes_the_room_its_new_content_needs() {
    for kind in ["text", "markdown"] {
        let view = |content| {
            let content = json!({"kind": kind, "content": content, "source": content});
            column([content, text("below")])
        };
        let mut screen = Screen::with(10, 5, view("one"));
        for content in ["one\n\ntwo", "one"] {
            screen.view(view(content));
            assert_eq!(screen.shown(), shown(10, 5, view(content)));
        }
    }
}

#[test]
fn a_kept_child_stays_as_it_is() {
    let whole = |clock| {
        let list = expanded(1, transcript(lines(12)));
        column([list, input("a"), text(clock)])
    };
    let mut screen = Screen::with(10, 5, whole("1s"));
    set(&mut screen, "a", "typed");
    screen.mouse(WHEEL_UP, 0, 0);
    let kept = || json!({"kind": "kept"});
    screen.view(column([kept(), kept(), text("2s")]));
    let shown = screen.shown();
    assert!(
        shown.starts_with("line 6") && shown.ends_with("\ntyped\n2s"),
        "{shown}"
    );
    screen.view(whole("2s"));
    assert_eq!(screen.shown(), shown);
}

#[test]
fn text_is_appended_to_a_widget() {
    for kind in ["text", "markdown"] {
        let stream =
            json!({"kind": kind, "key": "stream", "content": "ca", "source": "ca", "wrap": "word"});
        let mut screen = Screen::with(10, 4, column([text("title"), stream]));
        for text in ["fé", "\n\nnext"] {
            screen.send(json!({"kind": "append", "key": "stream", "text": text}));
        }
        assert_eq!(screen.shown(), "title\ncafé\n\nnext");
    }
}

#[test]
fn an_error_is_shown_over_the_view_and_takes_no_keys() {
    let mut screen = Screen::new(20, 3);
    screen.send(json!({"kind": "frontend_error", "message": "a broken\nview"}));
    assert_eq!(screen.shown(), "a broken view");
    screen.press("tab enter");
    assert_eq!(
        screen.inputs(),
        [json!({"kind": "key.tab"}), json!({"kind": "key.enter"})]
    );
    screen.view(lines(3));
    assert_eq!(screen.shown(), "a broken view\nline 1\nline 2");
    screen.send(json!({"kind": "frontend_error"}));
    assert_eq!(screen.shown(), "line 0\nline 1\nline 2");
}

#[test]
fn what_cannot_be_shown_is_said_and_the_view_stays() {
    for (rejected, reason) in [
        (
            json!({"kind": "append", "key": "missing", "text": "x"}),
            "no text or markdown widget with key \"missing\"",
        ),
        (
            json!({"kind": "view", "root": {"kind": "unknown"}}),
            "unknown variant `unknown`",
        ),
        (
            json!({"kind": "view", "root": with(text("x"), json!({"style": {"fg": "red"}}))}),
            "expected a #rrggbb color, not \"red\"",
        ),
    ] {
        let rows = [lines(9), with(text("before"), json!({"key": "stream"}))];
        let mut screen = Screen::with(60, 10, column(rows));
        screen.send(rejected);
        screen.send(json!({"kind": "append", "key": "stream", "text": " after"}));
        let shown = screen.shown();
        assert!(shown.replace('\n', " ").contains(reason), "{shown}");
        assert!(shown.ends_with("before after"), "{shown}");
    }
}

#[test]
fn copying_and_closing_are_for_the_terminal() {
    let mut screen = Screen::new(10, 2);
    let copy = screen.send(json!({"kind": "copy", "text": "copied"}));
    assert_eq!(copy, Some(Request::Copy("copied".into())));
    let close = screen.send(json!({"kind": "close"}));
    assert_eq!(close, Some(Request::Close(None)));
    let close = screen.send(json!({"kind": "close", "message": "why"}));
    assert_eq!(close, Some(Request::Close(Some("why".into()))));
}
