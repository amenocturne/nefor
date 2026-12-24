use super::*;

pub(super) fn prompt(value: &str, max_lines: u16) -> Value {
    json!({"kind": "text_input", "key": "prompt", "value": value, "focused": true,
        "on_change": "changed", "on_submit": "submitted",
        "min_lines": 1, "max_lines": max_lines, "selectable": false})
}

/// The draft after some keys. A `|` in `value` is where the cursor stands
/// before them, and one is typed at the end to show where they left it.
fn after(value: &str, keys: &str) -> String {
    let mut screen = Screen::with(40, 6, prompt(&value.replace('|', ""), 6));
    let (_, behind) = value.split_once('|').unwrap();
    for _ in behind.chars() {
        screen.press("left");
    }
    screen.press(keys);
    screen.press("|");
    let input = screen.inputs().pop().unwrap();
    input["value"].as_str().unwrap().to_owned()
}

#[test]
fn keys_move_the_cursor() {
    for (value, keys, expected) in [
        ("aé|", "left left", "|aé"),
        ("|aé", "right right right", "aé|"),
        ("abc\nde|f", "home", "abc\n|def"),
        ("abc\nd|ef", "end", "abc\ndef|"),
        ("ab|c\ndef", "ctrl+a", "|abc\ndef"),
        ("a|bc\ndef", "ctrl+e", "abc|\ndef"),
        ("foo bar baz|", "alt+left", "foo bar |baz"),
        ("foo bar |baz", "alt+left", "foo |bar baz"),
        ("|foo bar", "alt+right", "foo| bar"),
        ("foo| bar", "alt+right", "foo bar|"),
        ("hel|lo\nworld", "down", "hello\nwor|ld"),
        ("hello\nwor|ld", "up", "hel|lo\nworld"),
        // The shorter line ends before the column.
        ("ab\nhell|o", "up", "ab|\nhello"),
        ("a|\nЖ😀", "down", "a\nЖ|😀"),
    ] {
        assert_eq!(after(value, keys), expected, "{value:?} {keys}");
    }
}

#[test]
fn keys_edit_the_draft() {
    for (value, keys, expected) in [
        ("|", "h i space ?", "hi ?|"),
        ("a|b", "shift+enter", "a\n|b"),
        ("hello|", "backspace", "hell|"),
        ("aé|", "backspace", "a|"),
        ("|hello", "backspace", "|hello"),
        ("|hello", "delete", "|ello"),
        ("hello|", "delete", "hello|"),
        ("one\ntwo |three", "ctrl+u", "one\n|three"),
        ("hel|lo\nworld", "ctrl+k", "hel|\nworld"),
        ("foo bar baz|", "ctrl+w", "foo bar |"),
        ("foo   |", "alt+backspace", "|"),
        ("a-b-c|", "ctrl+w", "a-b-|"),
        ("foo_bar|", "ctrl+w", "|"),
        ("|foo bar", "alt+delete", "| bar"),
        ("hi|", "ctrl+v", "hi|"),
    ] {
        assert_eq!(after(value, keys), expected, "{value:?} {keys}");
    }
}

#[test]
fn shift_selects_what_the_next_edit_replaces() {
    for (value, keys, expected) in [
        ("h|ello", "shift+right shift+right shift+right X", "hX|o"),
        ("hell|o", "shift+left shift+left backspace", "he|o"),
        ("hell|o", "shift+home delete", "|o"),
        ("a|b\ncd", "shift+down X", "aX|d"),
        // Moving without shift drops the selection.
        ("hell|o", "shift+left left X", "heX|llo"),
    ] {
        assert_eq!(after(value, keys), expected, "{value:?} {keys}");
    }
}

#[test]
fn a_selection_made_with_shift_is_seen() {
    for (max_lines, value, keys, expected) in [
        (4, "hello", "shift+left shift+left", "hel[lo]"),
        (4, "hello", "home shift+right", "[h]ello"),
        (4, "one\ntwo", "shift+up shift+home", "[one ]\n[two]"),
        // A row that wraps at two spaces, a row that wraps, and an empty one.
        (
            4,
            "greeting  you",
            "home end alt+left shift+left",
            "greeting▮\nyou",
        ),
        (
            4,
            "hello world",
            "shift+alt+left shift+left",
            "hello▮\n[world]",
        ),
        (4, "a\n\nb", "up shift+left", "a▮\n\nb"),
        // An input of one line that is scrolled sideways.
        (1, "abcdefghijk", "shift+left shift+left", "cdefghi[jk"),
    ] {
        let seen = with_cursor(9, prompt(value, max_lines), keys);
        assert_eq!(seen, expected, "{value:?} {keys}");
    }
    let colored = with(
        prompt("abc", 1),
        json!({"style": {"selection_bg": {"indexed": 4}}}),
    );
    let mut screen = Screen::with(5, 1, colored);
    screen.press("left shift+left");
    let bytes = screen.resize(6, 1);
    assert!(bytes.contains("a\x1b[0;7;48;5;4mb\x1b[0mc"), "{bytes:?}");
}

#[test]
fn undo_and_redo_go_through_the_edits() {
    for (keys, expected) in [
        ("! ctrl+z", "hello|"),
        ("! ctrl+z ctrl+y", "hello!|"),
        ("! ? ctrl+z ctrl+z ctrl+z", "hello|"),
        ("ctrl+w ctrl+z", "hello|"),
        // A new edit leaves nothing to redo.
        ("! ctrl+z ? ctrl+y", "hello?|"),
    ] {
        assert_eq!(after("hello|", keys), expected, "{keys}");
    }
}

#[test]
fn a_paste_is_one_edit() {
    for (max_lines, pasted, expected) in [
        (6, "one\ntwo", "draft one\ntwo"),
        (6, "a\r\nb\rc", "draft a\nb\nc"),
        (1, "a\nb\rc", "draft a b c"),
    ] {
        let mut screen = Screen::with(20, 6, prompt("draft ", max_lines));
        screen.paste(pasted);
        let inputs = screen.inputs();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0]["value"], expected);
        screen.press("ctrl+z");
        assert_eq!(screen.inputs()[0]["value"], "draft ");
    }
}

#[test]
fn other_keys_go_to_the_config() {
    let told = |view: Value, keys: &str| {
        let mut screen = Screen::with(20, 6, view);
        screen.press(keys);
        let kinds = screen.inputs().into_iter();
        kinds
            .filter_map(|input| {
                input["kind"]
                    .as_str()?
                    .strip_prefix("key.")
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let keys = "ctrl+c ctrl+b ctrl+s alt+x super+v escape tab f5 pageup ctrl+left ctrl+backspace alt+enter ctrl+enter";
    let expected = keys.replace('+', "_");
    for max_lines in [1, 6] {
        assert_eq!(told(prompt("hi", max_lines), keys), expected);
    }
    // Up and down scroll the transcript when the cursor has no row to go to.
    assert_eq!(
        told(prompt("one", 1), "up down shift+enter"),
        "up down shift_enter"
    );
    assert_eq!(told(prompt("one\ntwo", 6), "down up up down"), "down up");
    let unfocused = with(prompt("hi", 6), json!({"focused": false}));
    assert_eq!(told(unfocused, "a enter up"), "a enter up");
}

#[test]
fn the_first_focused_prompt_gets_the_keys() {
    let other = |key, focused| with(prompt("", 1), json!({"key": key, "focused": focused}));
    let view = column([other("a", false), other("b", true), other("c", true)]);
    let mut screen = Screen::with(20, 3, view);
    screen.press("x enter");
    let inputs = screen.inputs();
    assert_eq!(
        inputs[0],
        json!({"kind": "input.change", "target_key": "b", "action": "changed", "value": "x"})
    );
    assert_eq!(
        inputs[1],
        json!({"kind": "input.submit", "target_key": "b", "action": "submitted", "value": "x"})
    );
    screen.view(other("a", false));
    screen.paste("lost");
    assert_eq!(screen.inputs(), [] as [Value; 0]);
}

/// The prompt with the cursor as `▮`, or as `[x]` over a character.
pub(super) fn with_cursor(width: u16, prompt: Value, keys: &str) -> String {
    let mut screen = Screen::with(width + 1, 4, column([prompt]));
    screen.press(keys);
    let bytes = screen.resize(width, 4);
    let mut rows = Vec::new();
    for row in bytes.split("\x1b[2K").skip(1) {
        let (row, _) = row.split_once("\x1b[0m\x1b[").unwrap();
        let row = row.strip_prefix("\x1b[0m").unwrap_or(row);
        let row = row
            .replace("\x1b[0;7m \x1b[0m", "▮")
            .replace("\x1b[0;7m ", "▮");
        let row = row.replace("\x1b[0;7m", "[").replace("\x1b[0m", "]");
        rows.push(row.trim_end().to_owned());
    }
    rows.join("\n").trim_end().to_owned()
}

#[test]
fn a_long_draft_wraps_and_scrolls_with_the_cursor() {
    let draft = "hello world foo bar";
    assert_eq!(
        with_cursor(12, prompt(draft, 3), ""),
        "hello world\nfoo bar▮"
    );
    assert_eq!(
        with_cursor(12, prompt(draft, 3), "up"),
        "hello w[o]rld\nfoo bar"
    );
    let rows = "1\n2\n3\n4\n5";
    assert_eq!(with_cursor(12, prompt(rows, 3), ""), "3\n4\n5▮");
    assert_eq!(
        with_cursor(12, prompt(rows, 3), "up up up home"),
        "[2]\n3\n4"
    );
    assert_eq!(with_cursor(12, prompt("a\n", 3), ""), "a\n▮");
    let address = "https://example.com/a/long/path";
    let shown = shown(12, 4, prompt(address, 6));
    assert_eq!(shown.replace('\n', ""), address);
    // A single line moves sideways instead.
    assert_eq!(with_cursor(6, prompt("abcdefgh", 1), ""), "defgh▮");
    assert_eq!(with_cursor(6, prompt("abcdefgh", 1), "home"), "[a]bcdef");
    // Half of a wide character is not drawn.
    assert_eq!(with_cursor(6, prompt("你好bc", 1), ""), " 好bc▮");
}

#[test]
fn a_word_wider_than_the_prompt_is_cut_into_rows() {
    for (value, expected) in [
        ("see abcdefghijkl on", "see\nabcdefgh\nijkl on▮"),
        ("abcdefghijkl", "abcdefgh\nijkl▮"),
        ("abcdefgh", "abcdefgh▮"),
    ] {
        assert_eq!(with_cursor(9, prompt(value, 4), ""), expected);
    }
}

#[test]
fn the_cursor_is_seen_wherever_it_stands() {
    for (width, value, keys, expected) in [
        (6, "hello", "", "hello▮"),
        (6, "one\ntwo", "home", "one\n[t]wo"),
        // A row wraps at a space: before it, behind it and between two.
        (6, "hello world", "alt+left left", "hello▮\nworld"),
        (6, "hello world", "alt+left", "hello\n[w]orld"),
        (6, "hello   world", "alt+left left", "hello▮\nworld"),
        (6, "hello ", "", "hello\n▮"),
    ] {
        let seen = with_cursor(width, prompt(value, 4), keys);
        assert_eq!(seen, expected, "{value:?} {keys}");
    }
}

#[test]
fn a_prompt_grows_to_its_limit() {
    let rows = |value| {
        let shown = shown(10, 9, column([prompt(value, 3), text("below")]));
        shown.lines().position(|row| row == "below").unwrap()
    };
    assert_eq!(rows(""), 1);
    assert_eq!(rows("abcd efgh ijkl"), 2);
    assert_eq!(rows("abcd efgh ijkl mnop qrst uvwx"), 3);
}

#[test]
fn the_wheel_looks_at_other_rows_until_the_next_key() {
    let mut screen = Screen::with(10, 3, prompt("1\n2\n3\n4\n5\n6", 3));
    assert_eq!(screen.shown(), "4\n5\n6");
    screen.wheel("up", 0, 0);
    assert_eq!(screen.shown(), "1\n2\n3");
    let wheel = screen.inputs().pop().unwrap();
    assert_eq!(
        (&wheel["scroll_y"], &wheel["scroll_y_max"]),
        (&json!(0), &json!(3))
    );
    screen.press("!");
    assert_eq!(screen.shown(), "4\n5\n6!");
}

#[test]
fn a_placeholder_shows_until_something_is_typed() {
    let empty = with(prompt("", 3), json!({"placeholder": "Ask"}));
    let mut screen = Screen::with(10, 3, empty);
    assert_eq!(screen.shown(), "Ask");
    screen.press("x");
    assert_eq!(screen.shown(), "x");
    screen.press("backspace");
    assert_eq!(screen.shown(), "Ask");
    for max_lines in [1, 3] {
        let empty = with(prompt("", max_lines), json!({"placeholder": "Ask"}));
        assert_eq!(with_cursor(10, empty, ""), "[A]sk");
    }
}

#[test]
fn a_replaced_draft_has_the_cursor_at_its_end() {
    let mut screen = Screen::with(20, 3, prompt("/mo", 3));
    screen.press("shift+left");
    screen.send(json!({"kind": "set_value", "key": "prompt", "value": "/model "}));
    screen.press("x");
    assert_eq!(screen.inputs().pop().unwrap()["value"], "/model x");
}
