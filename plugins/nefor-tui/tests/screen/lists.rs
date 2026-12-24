use super::*;

/// The rows a list shows, without what is after the first word.
fn numbers(screen: &Screen) -> Vec<usize> {
    let shown = screen.shown();
    let rows = shown.lines().filter_map(|row| row.strip_prefix("line "));
    rows.map(|row| row.split(' ').next().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn the_scrollbar_shows_where_the_list_is() {
    let bar = |screen: &Screen| -> String {
        let shown = screen.shown();
        shown
            .lines()
            .map(|row| row.chars().nth(9).unwrap_or(' '))
            .collect()
    };
    let list = |mode, count| with(list("list", lines(count)), json!({"scrollbar": mode}));
    let mut screen = Screen::with(10, 5, list("auto", 20));
    for (y, expected) in [(0, "█││││"), (7, "│█│││"), (15, "││││█")] {
        screen.send(json!({"kind": "scroll_to", "key": "list", "y": y}));
        assert_eq!(bar(&screen), expected);
        assert_eq!(numbers(&screen)[0], y);
    }
    // It hides when everything fits, and the list begins at its start.
    screen.resize(10, 20);
    assert_eq!(bar(&screen).trim(), "");
    assert_eq!(numbers(&screen).len(), 20);
    screen.resize(10, 5);
    assert_eq!(bar(&screen), "█││││");

    assert_eq!(bar(&Screen::with(10, 3, list("always", 2))), "███");
    assert_eq!(bar(&Screen::with(10, 5, list("never", 20))).trim(), "");
}

#[test]
fn a_list_that_becomes_shorter_shows_its_end() {
    let mut screen = Screen::with(10, 5, list("list", lines(20)));
    screen.send(json!({"kind": "scroll_to", "key": "list", "y": 12}));
    screen.view(list("list", lines(8)));
    assert_eq!(numbers(&screen), [3, 4, 5, 6, 7]);
}

#[test]
fn a_list_stays_one_row_from_its_start() {
    let sticky = |edge| with(list("list", lines(20)), json!({"stick_to": edge}));
    // One row from its end it goes back to the end, to show what comes.
    for (edge, y, expected) in [("start", 1, [1, 2, 3]), ("end", 16, [17, 18, 19])] {
        let mut screen = Screen::with(10, 3, sticky(edge));
        screen.send(json!({"kind": "scroll_to", "key": "list", "y": y}));
        for _ in 0..2 {
            screen.view(sticky(edge));
        }
        assert_eq!(numbers(&screen), expected, "{edge}");
    }
}

#[test]
fn a_transcript_follows_its_end_until_a_person_scrolls_up() {
    let transcript = |count| with(list("list", lines(count)), json!({"stick_to": "end"}));
    let mut screen = Screen::with(10, 3, transcript(10));
    assert_eq!(numbers(&screen), [7, 8, 9]);
    screen.view(transcript(20));
    assert_eq!(numbers(&screen), [17, 18, 19]);
    screen.wheel("up", 0, 0);
    let read = numbers(&screen);
    assert!(read[0] < 17);
    screen.view(transcript(30));
    assert_eq!(numbers(&screen), read);
    screen.send(json!({"kind": "scroll_by", "key": "list", "delta": 100}));
    screen.view(transcript(40));
    assert_eq!(numbers(&screen), [37, 38, 39]);
}

#[test]
fn the_config_is_told_when_its_command_moved_the_list() {
    let view = with(list("list", lines(9)), json!({"on_scroll": "moved"}));
    let mut screen = Screen::with(10, 4, view);
    let to_end = json!({"kind": "scroll_into_view", "key": "list"});
    screen.send(to_end.clone());
    assert_eq!(
        screen.inputs(),
        [
            json!({"kind": "scroll", "target_key": "list", "action": "moved",
            "scroll_y": 5, "scroll_y_max": 5, "viewport_height": 4})
        ]
    );
    screen.send(to_end);
    assert_eq!(screen.inputs(), [] as [Value; 0]);
}

#[test]
fn a_reveal_moves_the_list_only_as_far_as_needed_and_lasts() {
    let mut screen = Screen::with(10, 3, list("list", lines(20)));
    let mut reveal = |start, finish| {
        screen.send(
            json!({"kind": "scroll_reveal", "key": "list", "start": start, "finish": finish}),
        );
        numbers(&screen)
    };
    assert_eq!(reveal(1, 2), [0, 1, 2]);
    assert_eq!(reveal(9, 10), [7, 8, 9]);
    assert_eq!(reveal(4, 5), [4, 5, 6]);
    assert_eq!(reveal(19, 20), [17, 18, 19]);
    // The revealed row stays in sight when the terminal gets smaller.
    screen.resize(10, 2);
    assert_eq!(numbers(&screen), [18, 19]);
    screen.wheel("up", 0, 0);
    let chosen = numbers(&screen);
    assert!(chosen[0] < 18);
    screen.resize(10, 2);
    assert_eq!(numbers(&screen), chosen);
}

#[test]
fn a_prompt_in_a_scrolled_list_has_its_cursor_on_its_text() {
    let prompt = json!({"kind": "text_input", "key": "prompt", "value": "draft", "focused": true,
        "min_lines": 1, "max_lines": 1, "selectable": false});
    let mut screen = Screen::with(10, 3, list("list", column([lines(5), prompt])));
    screen.send(json!({"kind": "scroll_to", "key": "list", "y": 3}));
    let bytes = screen.resize(11, 3);
    assert!(bytes.contains("draft\x1b[0;7m "), "{bytes:?}");
}
