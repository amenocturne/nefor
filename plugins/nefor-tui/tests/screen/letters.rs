//! Letters of several characters: `и` with a breve, as macOS writes `й` in the
//! names of files, and emoji joined out of others.

use super::prompt::{prompt, with_cursor};
use super::*;

const SHORT_I: &str = "и\u{306}";
const CODER: &str = "👩\u{200d}💻";
const THUMB: &str = "👍\u{1f3fd}";
const FLAG: &str = "🇦🇷";

#[test]
fn a_letter_is_drawn_with_its_marks() {
    let marked = format!("мо{SHORT_I} e\u{301}\u{323} か\u{3099}");
    assert_eq!(shown(12, 1, text(&marked)), marked);
    // It takes the place of one and is not cut from its marks.
    let bytes = drawn(3, 2, text(&SHORT_I.repeat(4)));
    assert!(bytes.contains(&format!("\x1b[0m{}\x1b[0m", SHORT_I.repeat(3))));
    let row = row([expanded(1, text(SHORT_I)), text("│")]);
    assert!(drawn(4, 1, row).contains(&format!("{SHORT_I}  │")));
    // A mark that belongs to no letter is left out.
    assert_eq!(shown(4, 1, text("\u{306}a")), "a");
}

/// Terminals disagree on the width of what is left out here.
#[test]
fn an_emoji_of_several_characters_is_drawn_as_wide_as_everywhere() {
    for (emoji, expected) in [
        (CODER, "👩💻"),
        ("👨\u{200d}👩\u{200d}👧", "👨👩👧"),
        ("🏳\u{fe0f}\u{200d}🌈", "🏳🌈"),
        (THUMB, "👍"),
        ("❤\u{fe0f}", "❤"),
        (FLAG, FLAG),
    ] {
        assert_eq!(shown(9, 1, text(emoji)), expected);
    }
}

#[test]
fn tables_of_such_letters_are_straight() {
    let source =
        format!("| a | b |\n| --- | --- |\n| мо{SHORT_I} | 1 |\n| {CODER} | 2 |\n| {THUMB} | 3 |");
    let expected = format!(
        "\
│ a    │ b │
├──────┼───┤
│ мо{SHORT_I}  │ 1 │
│ 👩💻 │ 2 │
│ 👍   │ 3 │"
    );
    let table = json!({"kind": "markdown", "source": source, "wrap": "word"});
    assert_eq!(shown(20, 6, table), expected);
}

#[test]
fn keys_take_such_a_letter_as_one() {
    let after = |value: &str, keys: &str| {
        let mut screen = Screen::with(20, 6, prompt(value, 6));
        screen.press(keys);
        screen.press("|");
        let input = screen.inputs().pop().unwrap();
        input["value"].as_str().unwrap().to_owned()
    };
    for letter in [SHORT_I, CODER, THUMB, FLAG, "⚠\u{fe0f}"] {
        let value = format!("a{letter}b");
        for (keys, expected) in [
            ("left left", format!("a|{letter}b")),
            ("home right right", format!("a{letter}|b")),
            ("left backspace", "a|b".to_owned()),
            ("home right delete", "a|b".to_owned()),
            ("left shift+left X", "aX|b".to_owned()),
        ] {
            assert_eq!(after(&value, keys), expected, "{keys}");
        }
    }
    let words = format!("мо{SHORT_I} {SHORT_I}од");
    for (keys, expected) in [
        ("alt+left", format!("мо{SHORT_I} |{SHORT_I}од")),
        ("home alt+right", format!("мо{SHORT_I}| {SHORT_I}од")),
        ("ctrl+w", format!("мо{SHORT_I} |")),
    ] {
        assert_eq!(after(&words, keys), expected, "{keys}");
    }
    let rows = format!("{SHORT_I}{SHORT_I}\nab");
    assert_eq!(after(&rows, "left up"), format!("{SHORT_I}|{SHORT_I}\nab"));
}

#[test]
fn the_cursor_covers_the_whole_letter() {
    for (letter, drawn) in [(SHORT_I, SHORT_I), (CODER, "👩💻"), (THUMB, "👍")] {
        let draft = prompt(&format!("a{letter}b"), 3);
        let seen = with_cursor(9, draft, "left left");
        assert_eq!(seen, format!("a[{drawn}]b"));
    }
}

#[test]
fn such_letters_are_copied_whole() {
    let content = format!("{SHORT_I} {CODER} {THUMB} ⚠\u{fe0f}");
    let panel = with(
        column([text(&content)]),
        json!({"key": "panel", "selectable": true}),
    );
    let mut screen = Screen::with(20, 1, panel);
    assert_eq!(screen.select((0, 0), (12, 0)).unwrap(), content);
    // Also when the drag covers only a part.
    for x in 2..6 {
        assert_eq!(screen.select((x, 0), (x + 1, 0)).unwrap().trim(), CODER);
    }
}
