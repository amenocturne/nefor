use super::*;

/// The rows a list shows, without what is after the first word.
fn numbers(screen: &mut Screen) -> Vec<usize> {
    let shown = screen.shown();
    let rows = shown.lines().filter_map(|row| row.strip_prefix("line "));
    rows.map(|row| row.split(' ').next().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn the_scrollbar_shows_where_the_list_is() {
    let bar = |screen: &mut Screen| -> String {
        let shown = screen.shown();
        let last = shown.lines().map(|row| row.chars().nth(9).unwrap_or(' '));
        last.collect()
    };
    let mut screen = Screen::with(10, 5, list(lines(20)));
    for (y, expected) in [(0, "█││││"), (7, "│█│││"), (15, "││││█")] {
        screen.send(json!({"kind": "scroll_to", "key": "list", "y": y}));
        assert_eq!(bar(&mut screen), expected);
        assert_eq!(numbers(&mut screen)[0], y);
    }
    // It hides when everything fits, and the list begins at its start.
    screen.resize(10, 20);
    assert_eq!(bar(&mut screen).trim(), "");
    assert_eq!(numbers(&mut screen).len(), 20);
    screen.resize(10, 5);
    assert_eq!(bar(&mut screen), "█││││");
}

#[test]
fn a_list_that_becomes_shorter_shows_its_end() {
    let mut screen = Screen::with(10, 5, list(lines(20)));
    screen.send(json!({"kind": "scroll_to", "key": "list", "y": 12}));
    screen.view(list(lines(8)));
    assert_eq!(numbers(&mut screen), [3, 4, 5, 6, 7]);
}

#[test]
fn a_list_stays_one_row_from_its_start_or_its_end() {
    for (view, delta, expected) in [
        (list(lines(20)), 1, [1, 2, 3]),
        (transcript(lines(20)), -1, [16, 17, 18]),
    ] {
        let mut screen = Screen::with(10, 3, view.clone());
        screen.send(json!({"kind": "scroll_by", "key": "list", "delta": delta}));
        for _ in 0..2 {
            assert_eq!(numbers(&mut screen), expected);
            screen.view(view.clone());
        }
        screen.resize(11, 3);
        assert_eq!(numbers(&mut screen), expected);
    }
}

#[test]
fn a_transcript_follows_its_end_until_a_person_scrolls_up() {
    let mut screen = Screen::with(10, 3, transcript(lines(10)));
    assert_eq!(numbers(&mut screen), [7, 8, 9]);
    screen.view(transcript(lines(20)));
    assert_eq!(numbers(&mut screen), [17, 18, 19]);
    screen.mouse(WHEEL_UP, 0, 0);
    assert_eq!(numbers(&mut screen), [14, 15, 16]);
    screen.view(transcript(lines(30)));
    assert_eq!(numbers(&mut screen), [14, 15, 16]);
    screen.send(json!({"kind": "scroll_by", "key": "list", "delta": 100}));
    screen.view(transcript(lines(40)));
    assert_eq!(numbers(&mut screen), [37, 38, 39]);
}

/// So does one that begins after another was scrolled up.
#[test]
fn another_transcript_starts_at_its_end() {
    for between in [text("loading"), transcript(column([]))] {
        let mut screen = Screen::with(10, 3, transcript(lines(20)));
        screen.mouse(WHEEL_UP, 0, 0);
        screen.view(between);
        screen.view(transcript(lines(20)));
        assert_eq!(numbers(&mut screen), [17, 18, 19]);
    }
}

#[test]
fn the_config_is_told_when_its_command_moved_the_list() {
    let mut screen = Screen::with(10, 4, list(lines(9)));
    let to_end = json!({"kind": "scroll_into_view", "key": "list"});
    screen.send(to_end.clone());
    let place = json!({"kind": "scroll", "target_key": "list",
        "scroll_y": 5, "scroll_y_max": 5, "viewport_height": 4});
    assert_eq!(screen.inputs(), [place]);
    screen.send(to_end);
    assert_eq!(screen.inputs(), [] as [Value; 0]);
}

#[test]
fn a_command_scrolls_the_view_that_came_just_before_it() {
    let mut screen = Screen::with(10, 3, list(lines(4)));
    screen.send(json!({"kind": "view", "root": list(lines(20))}));
    screen.send(json!({"kind": "scroll_into_view", "key": "list"}));
    assert_eq!(numbers(&mut screen), [17, 18, 19]);
}

#[test]
fn a_reveal_moves_the_list_only_as_far_as_needed_and_lasts() {
    let mut screen = Screen::with(10, 3, list(lines(20)));
    let mut reveal = |start, finish| {
        screen.send(
            json!({"kind": "scroll_reveal", "key": "list", "start": start, "finish": finish}),
        );
        numbers(&mut screen)
    };
    assert_eq!(reveal(1, 2), [0, 1, 2]);
    assert_eq!(reveal(9, 10), [7, 8, 9]);
    assert_eq!(reveal(4, 5), [4, 5, 6]);
    assert_eq!(reveal(19, 20), [17, 18, 19]);
    // The revealed row stays in sight when the terminal gets smaller.
    screen.resize(10, 2);
    assert_eq!(numbers(&mut screen), [18, 19]);
    screen.mouse(WHEEL_UP, 0, 0);
    assert_eq!(numbers(&mut screen), [15, 16]);
    screen.resize(10, 2);
    assert_eq!(numbers(&mut screen), [15, 16]);
}
