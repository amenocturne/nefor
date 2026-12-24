use super::*;

#[test]
fn only_changed_rows_are_drawn_again() {
    let mut screen = Screen::new(10, 3);
    let view = |second| json!({"kind": "view", "root": column([text("first"), text(second)])});
    let update = |screen: &mut Screen, second| {
        let update = serde_json::from_value(view(second)).unwrap();
        screen.engine.update_view(update).unwrap();
        screen.draw()
    };
    let whole = "\x1b[2J";
    let first = update(&mut screen, "old");
    assert!(first.contains(whole) && first.contains("first") && first.contains("old"));
    let second = update(&mut screen, "new");
    assert!(!second.contains(whole) && !second.contains("first") && second.contains("new"));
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
        (json!({"reverse": true}), "0;7"),
        (json!({"strikethrough": true}), "0;9"),
        (json!({"fg": {"indexed": 196}}), "0;38;5;196"),
        (
            json!({"fg": {"rgb": [1, 2, 3]}, "bg": "reset"}),
            "0;38;2;1;2;3;49",
        ),
        (json!({"fg": "reset", "bg": {"indexed": 7}}), "0;39;48;5;7"),
        (
            json!({"bold": true, "bg": {"rgb": [10, 20, 30]}}),
            "0;1;48;2;10;20;30",
        ),
    ] {
        let bytes = drawn(4, 1, with(text("ab"), json!({"style": style(attributes)})));
        // The style covers the whole rectangle of a text.
        assert!(
            bytes.contains(&format!("\x1b[{code}mab  ")),
            "{code}: {bytes:?}"
        );
        let rule = with(fill("─"), json!({"style": style(json!({"bold": true}))}));
        assert!(drawn(4, 1, rule).contains("\x1b[0;1m────"));
    }
}

#[test]
fn each_span_has_its_own_style() {
    let spans = json!({"kind": "spans", "wrap": "none", "spans": [
        {"text": "ab", "style": style(json!({"fg": {"indexed": 1}}))},
        {"text": "cd", "style": style(json!({"bold": true}))},
    ]});
    assert!(drawn(6, 1, spans).contains("\x1b[0;38;5;1mab\x1b[0;1mcd\x1b[0m  "));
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
fn an_animation_plays_by_its_direction_and_holds_its_last_frame() {
    // Frames change every ten seconds, so that the time the test itself takes
    // doesn't matter.
    let played = |direction: &str, iterations: Option<u32>| {
        let mut screen = Screen::new(1, 1);
        // It starts when it comes on the screen, not with the terminal.
        screen.wait(Duration::from_secs(15));
        screen.view(
            json!({"kind": "animation", "frames": [{"text": "A"}, {"text": "B"}, {"text": "C"}],
                "duration_ms": 30_000, "iterations": iterations, "direction": direction}),
        );
        screen.wait(Duration::from_secs(5));
        let mut seen = screen.shown();
        for _ in 0..8 {
            screen.wait(Duration::from_secs(10));
            seen += &screen.shown();
        }
        (seen, screen.engine.wants_tick())
    };
    for (direction, iterations, expected) in [
        ("forward", None, ("ABCABCABC", true)),
        ("reverse", None, ("CBACBACBA", true)),
        ("alternate", None, ("ABCCBAABC", true)),
        ("forward", Some(1), ("ABCCCCCCC", false)),
        ("reverse", Some(1), ("CBAAAAAAA", false)),
        ("alternate", Some(1), ("ABCCCCCCC", false)),
        ("alternate", Some(2), ("ABCCBAAAA", false)),
    ] {
        let (seen, runs) = played(direction, iterations);
        assert_eq!(
            (seen.as_str(), runs),
            expected,
            "{direction} {iterations:?}"
        );
    }
}
