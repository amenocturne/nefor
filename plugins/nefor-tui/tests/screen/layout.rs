use super::*;

#[test]
fn rows_columns_gaps_and_padding() {
    let view = column([
        text("header"),
        with(
            row([expanded(1, text("L")), text("RIGHT")]),
            json!({"gap": 1}),
        ),
        json!({"kind": "padding", "top": 1, "bottom": 1, "left": 2, "child": text("body")}),
        with(column([text("a"), text("b")]), json!({"gap": 1})),
    ]);
    let expected = "\
header
L              RIGHT

  body

a

b";
    assert_eq!(shown(20, 8, view), expected);
}

#[test]
fn flexible_children_share_what_is_left() {
    let filled = |flex, char| expanded(flex, fill(char));
    let line = |view| shown(20, 1, view);
    assert_eq!(
        line(row([text("abc"), filled(1, "x")])),
        "abcxxxxxxxxxxxxxxxxx"
    );
    assert_eq!(
        line(row([filled(1, "a"), filled(3, "b")])),
        "aaaaabbbbbbbbbbbbbbb"
    );
    // What can't be divided goes to the last one.
    let thirds = row([filled(1, "a"), filled(1, "b"), filled(1, "c")]);
    assert_eq!(line(thirds), "aaaaaabbbbbbcccccccc");
    let full = row([text("20 columns of text.."), filled(1, "x")]);
    assert_eq!(line(full), "20 columns of text..");
}

#[test]
fn a_loose_child_takes_only_what_it_needs() {
    let label = |name| {
        let name = with(expanded(1, text(name)), json!({"loose": true}));
        row([text("prefix "), name, text(" (1/3)")])
    };
    assert_eq!(shown(30, 1, label("name")), "prefix name (1/3)");
    assert_eq!(shown(20, 1, label("very long name")), "prefix very  (1/3)");
}

#[test]
fn a_border_is_as_high_as_what_it_surrounds() {
    let rule = |left, right| {
        let rule = row([text(left), expanded(1, fill("─")), text(right)]);
        json!({"kind": "constrained", "max_height": 1, "child": rule})
    };
    let side = || json!({"kind": "constrained", "max_width": 1, "child": fill("│")});
    let body = row([side(), expanded(1, text("one\ntwo")), side()]);
    let boxed = column([rule("╭", "╮"), body, rule("╰", "╯"), text("below")]);
    assert_eq!(shown(6, 6, boxed), "╭────╮\n│one │\n│two │\n╰────╯\nbelow");
    // Without anything to measure by, it takes all the height there is.
    assert_eq!(shown(2, 3, row([fill("a"), fill("b")])), "aa\naa\naa");
    assert_eq!(
        shown(3, 3, column([expanded(1, text("x")), fill("─")])),
        "───\n───\n───"
    );
}

#[test]
fn constrained_bounds_its_child() {
    let bounded = |bounds, child| {
        let bounded = with(json!({"kind": "constrained", "child": child}), bounds);
        row([bounded, text("|")])
    };
    let narrow = bounded(json!({"max_width": 6}), text("hello world"));
    assert_eq!(shown(20, 2, narrow), "hello |\nworld");
    let wide = bounded(json!({"min_width": 6}), text("x"));
    assert_eq!(shown(20, 1, wide), "x     |");
    let too_wide = bounded(json!({"min_width": 30, "max_width": 40}), text("x"));
    assert_eq!(shown(8, 1, too_wide), "x");
}

fn anchored(anchor: &str, size: Value, child: Value) -> Value {
    let anchored = json!({"kind": "anchored", "anchor": anchor, "child": child});
    with(anchored, size)
}

#[test]
fn anchored_places_its_child() {
    for (anchor, expected) in [("center", "\n    AB"), ("top_right", "        AB")] {
        let view = anchored(anchor, json!({}), text("AB"));
        assert_eq!(shown(10, 4, view), expected, "{anchor}");
    }
}

#[test]
fn sidebar_and_popup_resize_without_replacing_the_view() {
    let side =
        json!({"kind": "constrained", "max_width": 8, "max_width_percent": 40, "child": fill("s")});
    let mut screen = Screen::with(20, 1, row([expanded(1, fill("c")), side]));
    let wide = screen.shown();
    assert_eq!(wide, "ccccccccccccssssssss");
    screen.resize(10, 1);
    assert_eq!(screen.shown(), "ccccccssss");
    screen.resize(20, 1);
    assert_eq!(screen.shown(), wide);

    let size = json!({"width": {"percent": 50}, "height": {"percent": 50},
        "min_width": 6, "min_height": 2});
    let mut screen = Screen::with(16, 6, anchored("center", size, fill("x")));
    let wide = screen.shown();
    assert_eq!(wide, "\n    xxxxxxxx\n    xxxxxxxx\n    xxxxxxxx");
    screen.resize(8, 3);
    assert_eq!(screen.shown(), " xxxxxx\n xxxxxx");
    screen.resize(4, 1);
    assert_eq!(screen.shown(), "xxxx");
    screen.resize(16, 6);
    assert_eq!(screen.shown(), wide);
}

#[test]
fn a_popup_hides_what_is_in_its_rectangle() {
    let behind = text("aaaaaaaaaa\nbbbbbbbbbb\ncccccccccc");
    let over = |popup| shown(10, 3, json!({"kind": "stack", "children": [behind, popup]}));
    assert_eq!(
        over(anchored("center", json!({}), text("POP"))),
        "aaaaaaaaaa\nbbbPOPbbbb\ncccccccccc"
    );
    let sized = json!({"width": {"cells": 4}, "height": {"cells": 2}});
    assert_eq!(
        over(anchored("top_right", sized, text("x"))),
        "aaaaaax\nbbbbbb\ncccccccccc"
    );
    let half = json!({"width": {"percent": 50}});
    assert_eq!(
        over(anchored("top_right", half, text("hi there"))),
        "aaaaahi\nbbbbbthere\ncccccccccc"
    );
    let too_big = json!({"width": {"cells": 100}, "height": {"cells": 100}});
    assert_eq!(over(anchored("top_right", too_big, text("all"))), "all");
}

#[test]
fn text_wraps_or_is_cut_by_its_mode() {
    for (mode, width, content, expected) in [
        ("word", 6, "hello world", "hello\nworld"),
        ("word", 10, "a\nb", "a\nb"),
        ("word", 10, "a\n\nb", "a\n\nb"),
        ("char", 3, "abcd\n\n\ne", "abc\nd\n\n\ne"),
        // A word that fits in no row is cut.
        ("word", 6, "hi superlongword", "hi\nsuperl\nongwor\nd"),
        (
            "word",
            6,
            "superlong day by day",
            "superl\nong\nday by\nday",
        ),
        ("word", 6, "superlongwor d", "superl\nongwor\nd"),
        ("word", 6, "superlo day", "superl\no day"),
        ("char", 3, "abcdefg", "abc\ndef\ng"),
        ("none", 4, "abcdefghij", "abcd"),
        ("ellipsis", 10, "semantic-projection", "semantic-…"),
        ("ellipsis", 7, "语义workflow", "语义wo…"),
        ("ellipsis", 1, "你", "…"),
        ("tail", 14, "prefix/useful/file.rs", "useful/file.rs"),
        ("tail", 11, "你你/useful.rs", "/useful.rs"),
        (
            "tail_ellipsis",
            15,
            "prefix/useful/file.rs",
            "…useful/file.rs",
        ),
        (
            "tail_ellipsis",
            21,
            "prefix/useful/file.rs",
            "prefix/useful/file.rs",
        ),
        ("tail_ellipsis", 12, "你你/useful.rs", "…/useful.rs"),
    ] {
        let text = with(text(content), json!({"wrap": mode}));
        assert_eq!(shown(width, 5, text), expected, "{mode} {content}");
        let spans = json!({"kind": "spans", "wrap": mode, "spans": [{"text": content}]});
        assert_eq!(
            shown(width, 5, spans),
            expected,
            "{mode} {content} in spans"
        );
    }
}

#[test]
fn an_empty_text_and_a_last_line_break_take_no_row() {
    let view = column([text(""), text("a\n"), text("b\n\n"), text("c")]);
    assert_eq!(shown(5, 5, view), "a\nb\n\nc");
}

#[test]
fn spans_wrap_as_one_text() {
    let span = |text| json!({"text": text});
    let spans =
        json!({"kind": "spans", "wrap": "word", "spans": [span("one tw"), span("o three")]});
    assert_eq!(shown(8, 2, spans), "one two\nthree");
}
