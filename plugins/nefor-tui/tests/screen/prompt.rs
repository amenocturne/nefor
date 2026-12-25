use super::*;

pub(super) fn prompt() -> Value {
    json!({"kind": "text_input", "key": "prompt", "focused": true, "max_lines": 6})
}

/// A prompt with a draft that can't be undone.
pub(super) fn typed(width: u16, height: u16, value: &str) -> Screen {
    let mut screen = Screen::with(width, height, column([prompt()]));
    screen.send(json!({"kind": "set_value", "key": "prompt", "value": value, "expected": ""}));
    screen
}

/// What is typed after some more keys.
fn value_after(screen: &mut Screen, keys: &str) -> String {
    screen.press(keys);
    let input = screen.inputs().pop().unwrap();
    input["value"].as_str().unwrap().to_owned()
}

/// The draft after some keys. A `|` in `value` is where the cursor stands
/// before them, and one is typed at the end to show where they left it.
fn after(value: &str, keys: &str) -> String {
    let mut screen = typed(40, 6, &value.replace('|', ""));
    let (_, behind) = value.split_once('|').unwrap();
    for _ in behind.chars() {
        screen.press("left");
    }
    screen.press(keys);
    value_after(&mut screen, "|")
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
    for (value, keys, expected) in [
        ("hello", "shift+left shift+left", "hel[lo]"),
        ("hello", "home shift+right", "[h]ello"),
        ("one\ntwo", "shift+up shift+home", "[one ]\n[two]"),
        // A row that wraps at two spaces, a row that wraps, and an empty one.
        (
            "greeting  you",
            "home end alt+left shift+left",
            "greeting▮\nyou",
        ),
        (
            "hello world",
            "shift+alt+left shift+left",
            "hello▮\n[world]",
        ),
        ("a\n\nb", "up shift+left", "a▮\n\nb"),
    ] {
        assert_eq!(with_cursor(9, value, keys), expected, "{value:?} {keys}");
    }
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
    for (pasted, expected) in [
        ("one\ntwo", "draft one\ntwo"),
        ("a\r\nb\rc", "draft a\nb\nc"),
    ] {
        let mut screen = typed(20, 6, "draft ");
        screen.paste(pasted);
        let change = json!({"kind": "input.change", "value": expected});
        assert_eq!(screen.inputs(), [change]);
        assert_eq!(value_after(&mut screen, "ctrl+z"), "draft ");
    }
}

#[test]
fn enter_sends_the_draft_and_empties_the_prompt() {
    let mut screen = typed(20, 6, "");
    for draft in ["copper", "silver"] {
        screen.paste(draft);
        screen.press("enter");
        let kinds = ["input.change", "input.submit"];
        let sent = kinds.map(|kind| json!({"kind": kind, "value": draft}));
        assert_eq!(screen.inputs(), sent);
        assert_eq!(screen.shown(), "");
    }
    // What was sent can't be undone.
    screen.press("ctrl+z");
    assert_eq!(screen.inputs(), [] as [Value; 0]);
}

#[test]
fn other_keys_go_to_the_config() {
    let told = |mut screen: Screen, keys: &str| {
        screen.press(keys);
        let kinds = screen.inputs().into_iter();
        let keys = kinds
            .filter_map(|input| Some(input["kind"].as_str()?.strip_prefix("key.")?.to_owned()));
        keys.collect::<Vec<_>>().join(" ")
    };
    let keys = "ctrl+c ctrl+b ctrl+s alt+x super+v alt+up super+down escape tab f5 pageup ctrl+left ctrl+backspace alt+enter ctrl+enter";
    assert_eq!(
        told(typed(20, 6, "two\nrows"), keys),
        keys.replace('+', "_")
    );
    // Home and End too, when there is no text to move in.
    assert_eq!(told(typed(20, 6, ""), "home end"), "home end");
    assert_eq!(told(typed(20, 6, "x"), "home end"), "");
    // Up and down scroll the transcript when the cursor has no row to go to.
    let keys = "down up up down";
    assert_eq!(told(typed(20, 6, "one\ntwo"), keys), "down up");
    let unfocused = with(prompt(), json!({"focused": false}));
    let unfocused = Screen::with(20, 6, unfocused);
    assert_eq!(told(unfocused, "a enter up"), "a enter up");
}

#[test]
fn the_first_focused_prompt_gets_the_keys() {
    let other = |key, focused| with(prompt(), json!({"key": key, "focused": focused}));
    let view = column([other("a", false), other("b", true), other("c", true)]);
    let mut screen = Screen::with(20, 3, view);
    screen.press("x");
    assert_eq!(screen.shown(), "\nx");
    screen.view(other("a", false));
    screen.inputs();
    screen.paste("lost");
    assert_eq!(screen.inputs(), [] as [Value; 0]);
}

/// The prompt with the cursor as `▮`, or as `[x]` over a character.
pub(super) fn with_cursor(width: u16, value: &str, keys: &str) -> String {
    let mut screen = typed(width + 1, 6, value);
    screen.press(keys);
    screen.draw();
    let bytes = screen.resize(width, 6);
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
    assert_eq!(with_cursor(12, draft, ""), "hello world\nfoo bar▮");
    assert_eq!(with_cursor(12, draft, "up"), "hello w[o]rld\nfoo bar");
    let rows = "1\n2\n3\n4\n5\n6\n7\n8";
    assert_eq!(with_cursor(12, rows, ""), "3\n4\n5\n6\n7\n8▮");
    let up = "up up up up up up home";
    assert_eq!(with_cursor(12, rows, up), "[2]\n3\n4\n5\n6\n7");
    assert_eq!(with_cursor(12, "a\n", ""), "a\n▮");
    let address = "https://example.com/a/long/path";
    let shown = typed(12, 4, address).shown();
    assert_eq!(shown.replace('\n', ""), address);
}

#[test]
fn a_word_wider_than_the_prompt_is_cut_into_rows() {
    for (value, keys, expected) in [
        ("see abcdefghijkl on", "", "see\nabcdefgh\nijkl on▮"),
        ("abcdefghijkl", "", "abcdefgh\nijkl▮"),
        ("abcdefgh", "", "abcdefgh▮"),
        // A tab takes no column, and still belongs to the first row.
        ("\tabcdefghijkl", "", "abcdefgh\nijkl▮"),
        ("\tabcdefghijkl", "up home", "[a]bcdefgh\nijkl"),
    ] {
        assert_eq!(with_cursor(9, value, keys), expected, "{value:?} {keys}");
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
        let seen = with_cursor(width, value, keys);
        assert_eq!(seen, expected, "{value:?} {keys}");
    }
}

#[test]
fn a_prompt_grows_to_its_limit() {
    let rows = |value| {
        let mut screen = typed(10, 9, value);
        screen.view(column([prompt(), text("below")]));
        let shown = screen.shown();
        shown.lines().position(|row| row == "below").unwrap()
    };
    assert_eq!(rows(""), 1);
    assert_eq!(rows("abcd efgh ijkl"), 2);
    assert_eq!(rows("1\n2\n3\n4\n5\n6\n7"), 6);
}

#[test]
fn the_wheel_looks_at_other_rows_until_the_next_key() {
    let mut screen = typed(10, 6, "1\n2\n3\n4\n5\n6\n7\n8\n9");
    assert_eq!(screen.shown(), "4\n5\n6\n7\n8\n9");
    screen.mouse(WHEEL_UP, 0, 0);
    assert_eq!(screen.shown(), "1\n2\n3\n4\n5\n6");
    assert_eq!(screen.inputs(), [json!({"kind": "mouse.wheel"})]);
    screen.press("!");
    assert_eq!(screen.shown(), "4\n5\n6\n7\n8\n9!");
}

#[test]
fn a_placeholder_shows_until_something_is_typed() {
    let view = with(prompt(), json!({"placeholder": "Ask"}));
    let mut screen = Screen::with(10, 3, view);
    let bytes = screen.resize(9, 3);
    assert!(bytes.contains("\x1b[0;7mA\x1b[0msk"), "{bytes:?}");
    screen.press("x");
    assert_eq!(screen.shown(), "x");
    screen.press("backspace");
    assert_eq!(screen.shown(), "Ask");
}

#[test]
fn a_draft_is_replaced_only_if_it_still_is_what_the_config_expects() {
    let mut screen = typed(20, 3, "/mo");
    screen.press("shift+left");
    let set = |value, expected| json!({"kind": "set_value", "key": "prompt", "value": value, "expected": expected});
    screen.send(set("/model ", "/mo"));
    screen.send(set("/new", "/ne"));
    // The cursor is at its end.
    assert_eq!(value_after(&mut screen, "x"), "/model x");
    screen.press("left");
    screen.send(set("/model x", "/model x"));
    assert_eq!(value_after(&mut screen, "y"), "/model yx");
}

#[test]
fn letters_typed_while_the_config_changes_the_draft_stay_behind_the_new_text() {
    let unfocused = with(prompt(), json!({"focused": false}));
    let mut screen = Screen::with(20, 3, unfocused);
    // The config gives the prompt the focus, but the terminal hears of it only after two letters.
    screen.press("/ q");
    let keys = screen.inputs();
    assert_eq!([&keys[0]["kind"], &keys[1]["kind"]], ["key./", "key.q"]);
    screen.view(prompt());
    screen.press("u i");
    let set = |value, expected| json!({"kind": "set_value", "key": "prompt", "value": value, "expected": expected});
    screen.send(set("/", ""));
    screen.press("t");
    screen.send(set("/q", "/"));
    assert_eq!(screen.shown(), "/quit");
    let told = screen.inputs().pop().unwrap();
    assert_eq!([&told["kind"], &told["value"]], ["input.change", "/quit"]);

    // What the config changes by itself doesn't have to be told to it.
    screen.send(set("/quit now", "/quit"));
    assert_eq!(screen.inputs(), Vec::<Value>::new());
    // Something else was typed instead.
    screen.press("ctrl+u");
    screen.inputs();
    screen.send(set("late", "/quit now"));
    assert_eq!(screen.shown(), "");
}

#[test]
fn a_new_view_keeps_the_draft_with_its_cursor_and_selection() {
    let mut screen = typed(20, 3, "café");
    screen.press("shift+left");
    screen.view(column([prompt(), text("new")]));
    assert_eq!(value_after(&mut screen, "s"), "cafs");
}
