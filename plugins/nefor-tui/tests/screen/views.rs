use super::*;

/// An input takes its value when it is mounted and has its own draft after
/// that, so the draft tells whether a widget is still the same one.
fn input(key: Option<&str>, value: &str) -> Value {
    json!({"kind": "text_input", "key": key, "value": value, "focused": false,
        "min_lines": 1, "max_lines": 1, "selectable": false})
}

#[test]
fn a_widget_of_the_same_kind_and_key_stays_the_same() {
    let after = |old: Vec<Value>, new: Vec<Value>| {
        let mut screen = Screen::with(10, 4, column(old));
        screen.view(column(new));
        screen.shown()
    };
    let [a, b] = [Some("a"), Some("b")];
    let swapped = after(
        vec![input(a, "1"), input(b, "2")],
        vec![input(b, "new"), input(a, "new")],
    );
    assert_eq!(swapped, "2\n1");
    // Without a key, the place decides.
    let by_place = after(
        vec![input(None, "1"), input(None, "2")],
        vec![input(None, "new"), text("two"), input(None, "third")],
    );
    assert_eq!(by_place, "1\ntwo\nthird");
    assert_eq!(after(vec![input(a, "1")], vec![input(b, "new")]), "new");
}

#[test]
fn a_kept_child_stays_as_it_is() {
    let list = column([input(Some("a"), "1"), text("long")]);
    let mut screen = Screen::with(10, 4, column([list, text("1s")]));
    screen.view(column([json!({"kind": "kept"}), text("2s")]));
    assert_eq!(screen.shown(), "1\nlong\n2s");
}

#[test]
fn text_is_appended_only_to_one_widget() {
    let stream = || json!({"kind": "markdown", "key": "stream", "source": "**ca", "wrap": "word"});
    let mut screen = Screen::with(10, 4, column([text("title"), stream()]));
    let append = |text| json!({"kind": "append", "key": "stream", "text": text});
    screen.send(append("fé**"));
    screen.send(append("\n\nnext"));
    assert_eq!(screen.shown(), "title\ncafé\n\nnext");

    screen.view(column([stream(), stream()]));
    let update = serde_json::from_value(append("no")).unwrap();
    assert!(screen.engine.update_view(update).is_err());
    assert_eq!(screen.shown(), "**ca\n\n**ca");
}
