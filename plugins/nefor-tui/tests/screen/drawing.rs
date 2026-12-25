use super::*;

#[test]
fn only_changed_rows_are_drawn_again() {
    let mut screen = Screen::new(10, 3);
    let view = |second| column([text("first"), text(second)]);
    let whole = "\x1b[2J";
    let first = screen.view(view("old"));
    assert!(first.contains(whole) && first.contains("first") && first.contains("old"));
    let second = screen.view(view("new"));
    assert!(!second.contains(whole) && !second.contains("first") && second.contains("new"));
    assert_eq!(screen.view(view("new")), "");
    let resized = screen.resize(20, 3);
    assert!(resized.contains(whole) && resized.contains("first"));
}

#[test]
fn a_frame_appears_at_once() {
    let bytes = drawn(10, 1, text("hi"));
    assert!(bytes.starts_with("\x1b[?2026h") && bytes.ends_with("\x1b[?2026l"));
}

#[test]
fn every_attribute_and_color_reaches_the_terminal() {
    for (attributes, code) in [
        (json!({}), "0"),
        (json!({"bold": true}), "0;1"),
        (json!({"italic": true}), "0;3"),
        (json!({"underline": true}), "0;4"),
        (json!({"strikethrough": true}), "0;9"),
        (json!({"fg": "#010203"}), "0;38;2;1;2;3"),
        (json!({"bold": true, "bg": "#0a141E"}), "0;1;48;2;10;20;30"),
    ] {
        let bytes = drawn(4, 1, with(text("ab"), json!({"style": attributes})));
        // The style covers the whole rectangle of a text.
        assert!(
            bytes.contains(&format!("\x1b[{code}mab  ")),
            "{code}: {bytes:?}"
        );
        let rule = with(fill("─"), json!({"style": {"bold": true}}));
        assert!(drawn(4, 1, rule).contains("\x1b[0;1m────"));
    }
}

#[test]
fn each_span_has_its_own_style() {
    let spans = json!({"kind": "spans", "wrap": "none", "spans": [
        {"text": "ab", "fg": "#010203"},
        {"text": "cd", "bold": true},
    ]});
    assert!(drawn(6, 1, spans).contains("\x1b[0;38;2;1;2;3mab\x1b[0;1mcd\x1b[0m  "));
}

/// The terminal itself moves two columns after a wide character. A blank sent
/// for the second one would push the rest of the row to the right.
#[test]
fn a_wide_character_takes_two_columns() {
    for content in ["你好x", "📄:x"] {
        let view = row([expanded(1, text(content)), text("│")]);
        let bytes = drawn(8, 1, view);
        let blanks = " ".repeat(if content.starts_with('你') { 2 } else { 3 });
        assert!(bytes.contains(&format!("{content}{blanks}│")), "{bytes:?}");
    }
}

#[test]
fn half_of_a_wide_character_is_not_drawn() {
    let narrow = json!({"kind": "constrained", "max_width": 1, "child": text("x")});
    let shown = shown(
        4,
        1,
        json!({"kind": "stack", "children": [text("ab"), text("你"), narrow]}),
    );
    assert_eq!(shown, "x");
}
