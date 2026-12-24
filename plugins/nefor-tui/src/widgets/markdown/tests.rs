use super::table::char_display_width;
use super::*;
use crate::desc::Color;

/// Test shim: keeps the historical 2-arg call shape working. Most
/// tests don't care about the table-fit budget — pass `None` so the
/// renderer falls back to natural widths.
fn render_to_styled_chars(source: &str, theme: Option<&MarkdownTheme>) -> Vec<StyledChar> {
    super::render_to_styled_chars(source, theme, None)
}

fn neutral_text(s: &str) -> Vec<StyledChar> {
    s.chars()
        .map(|ch| StyledChar {
            ch,
            style: Style::default(),
            link: None,
        })
        .collect()
}

#[test]
fn neutral_theme_renders_plain_text() {
    let r = render_to_styled_chars("hello world", None);
    assert_eq!(r, neutral_text("hello world\n"));
}

#[test]
fn missing_theme_entries_fall_through_to_neutral() {
    // Bold span with empty theme → no style applied (still neutral).
    let theme = MarkdownTheme::default();
    let r = render_to_styled_chars("**bold**", Some(&theme));
    for ch in &r {
        assert_eq!(
            ch.style,
            Style::default(),
            "empty theme should yield neutral chars"
        );
    }
}

#[test]
fn bold_theme_applies_to_strong_text() {
    let bold = Style {
        bold: true,
        ..Style::default()
    };
    let theme = MarkdownTheme {
        bold: Some(bold),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("a **b** c", Some(&theme));
    // Find the 'b' and confirm it's bold; surrounding chars are neutral.
    let b_char = r.iter().find(|c| c.ch == 'b').expect("b present");
    assert!(b_char.style.bold);
    let a_char = r.iter().find(|c| c.ch == 'a').expect("a present");
    assert!(!a_char.style.bold);
}

#[test]
fn italic_theme_applies_to_emphasis() {
    let italic = Style {
        italic: true,
        ..Style::default()
    };
    let theme = MarkdownTheme {
        italic: Some(italic),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("_em_", Some(&theme));
    let e = r.iter().find(|c| c.ch == 'e').expect("e present");
    assert!(e.style.italic);
}

#[test]
fn inline_code_styled_when_themed() {
    let code = Style {
        fg: Some(Color::Indexed(208)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        code: Some(code),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("`code`", Some(&theme));
    let c = r.iter().find(|c| c.ch == 'c').expect("c present");
    assert_eq!(c.style.fg, Some(Color::Indexed(208)));
}

#[test]
fn code_block_styled_when_themed() {
    let cb = Style {
        fg: Some(Color::Indexed(244)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        code_block: Some(cb),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("```\nx = 1\n```", Some(&theme));
    let x = r.iter().find(|c| c.ch == 'x').expect("x present");
    assert_eq!(x.style.fg, Some(Color::Indexed(244)));
}

/// Bug A3: code-block lines must pad out to `available_width` with
/// code_block-styled spaces so the bg fills a full rectangle, not
/// just the cells the source occupies. Without the pad the dark
/// bg ends mid-row and the rest of every row carries the
/// terminal-default bg — visible as a brownish patch ending mid-
/// line on warm-profile terminals.
#[test]
fn code_block_pads_each_line_to_available_width_with_themed_bg() {
    let cb = Style {
        fg: Some(Color::Indexed(7)),
        bg: Some(Color::Indexed(238)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        code_block: Some(cb),
        ..MarkdownTheme::default()
    };
    // Width budget = 20; 'x = 1' is 5 cells, expect 15 trailing
    // padding cells with the same code_block bg style.
    let r = super::render_to_styled_chars("```\nx = 1\n```", Some(&theme), Some(20));
    // Find the row of 'x = 1' chars; everything from `x` until the
    // next `\n` should carry code_block bg, including the pad.
    let mut started = false;
    let mut bg_run = 0usize;
    for sc in &r {
        if sc.ch == 'x' {
            started = true;
        }
        if !started {
            continue;
        }
        if sc.ch == '\n' {
            break;
        }
        assert_eq!(
            sc.style.bg,
            Some(Color::Indexed(238)),
            "every cell on the code-block row must carry the bg, including padding"
        );
        bg_run += 1;
    }
    // 'x = 1' = 5 chars + 15 padding = 20 cells total.
    assert_eq!(
        bg_run, 20,
        "code-block row should cover the full 20-column width budget"
    );
}

#[test]
fn each_heading_level_styled_independently() {
    let h1 = Style {
        bold: true,
        fg: Some(Color::Indexed(196)),
        ..Style::default()
    };
    let h2 = Style {
        italic: true,
        ..Style::default()
    };
    let h3 = Style {
        underline: true,
        ..Style::default()
    };
    let h4 = Style {
        reverse: true,
        ..Style::default()
    };
    let h5 = Style {
        bold: true,
        italic: true,
        ..Style::default()
    };
    let h6 = Style {
        fg: Some(Color::Indexed(8)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        h1: Some(HeadingStyle {
            style: h1,
            prefix: None,
        }),
        h2: Some(HeadingStyle {
            style: h2,
            prefix: None,
        }),
        h3: Some(HeadingStyle {
            style: h3,
            prefix: None,
        }),
        h4: Some(HeadingStyle {
            style: h4,
            prefix: None,
        }),
        h5: Some(HeadingStyle {
            style: h5,
            prefix: None,
        }),
        h6: Some(HeadingStyle {
            style: h6,
            prefix: None,
        }),
        ..MarkdownTheme::default()
    };
    for (level, expected) in [
        ("# x", h1),
        ("## x", h2),
        ("### x", h3),
        ("#### x", h4),
        ("##### x", h5),
        ("###### x", h6),
    ] {
        let r = render_to_styled_chars(level, Some(&theme));
        let x = r.iter().find(|c| c.ch == 'x').expect("x present");
        assert_eq!(x.style, expected, "for {level}");
    }
}

#[test]
fn unordered_list_emits_dash_marker() {
    let r = render_to_styled_chars("- item one\n- item two", None);
    let s: String = r.iter().map(|c| c.ch).collect();
    assert!(s.contains("- item one"));
    assert!(s.contains("- item two"));
}

#[test]
fn ordered_list_emits_numbered_markers() {
    let r = render_to_styled_chars("1. one\n2. two", None);
    let s: String = r.iter().map(|c| c.ch).collect();
    assert!(s.contains("1. one"));
    assert!(s.contains("2. two"));
}

#[test]
fn list_marker_themed() {
    let marker = Style {
        fg: Some(Color::Indexed(244)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        list_marker: Some(marker),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("- item", Some(&theme));
    let dash = r.iter().find(|c| c.ch == '-').expect("- marker");
    assert_eq!(dash.style.fg, Some(Color::Indexed(244)));
    let i = r.iter().find(|c| c.ch == 'i').expect("body");
    // Body is plain — list_marker theme only paints the marker.
    assert_ne!(i.style, dash.style);
}

#[test]
fn blockquote_marker_emitted_and_themed() {
    let q = Style {
        italic: true,
        ..Style::default()
    };
    let theme = MarkdownTheme {
        blockquote: Some(q),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("> quoted text", Some(&theme));
    let s: String = r.iter().map(|c| c.ch).collect();
    // Walker emits a `▎ ` left-rail glyph styled with the blockquote
    // theme — heavier than `> ` and reads as a quote rail rather
    // than email-style angle-quote.
    assert!(s.contains("▎ "));
    let rail = r.iter().find(|c| c.ch == '▎').expect("rail glyph present");
    assert!(rail.style.italic);
}

#[test]
fn link_targets_follow_rendered_text_through_wrapping() {
    let chars = render_to_styled_chars("before [click here](https://example.com/path) after", None);
    let rows = crate::wrap::wrap_styled(&chars, 10, crate::desc::WrapMode::Word);
    let linked: String = rows
        .iter()
        .flatten()
        .filter(|c| c.link.is_some())
        .map(|c| c.ch)
        .collect();
    assert_eq!(linked, "click here");
    assert!(rows.iter().flatten().filter(|c| c.link.is_some()).all(|c| {
        c.link.as_ref().map(|target| target.as_str()) == Some("https://example.com/path")
    }));
}

#[test]
fn relative_link_targets_preserve_metadata() {
    let chars = render_to_styled_chars("[local](docs/readme.md)", None);
    assert_eq!(chars.iter().map(|c| c.ch).collect::<String>(), "local\n");
    assert!(chars
        .iter()
        .filter(|c| c.ch != '\n')
        .all(|c| c.link.as_ref().map(|t| t.as_str()) == Some("docs/readme.md")));
}

#[test]
fn link_theme_applies_to_link_text() {
    let l = Style {
        underline: true,
        ..Style::default()
    };
    let theme = MarkdownTheme {
        link: Some(l),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("[here](http://x)", Some(&theme));
    let h = r.iter().find(|c| c.ch == 'h').expect("h");
    assert!(h.style.underline);
}

#[test]
fn paragraphs_separated_by_newlines() {
    let r = render_to_styled_chars("first\n\nsecond", None);
    let s: String = r.iter().map(|c| c.ch).collect();
    assert!(s.contains("first\n"));
    assert!(s.contains("second"));
}

/// Single newlines inside a paragraph land as real `\n` rows, not
/// spaces. Bug-A regression: when a tool's multi-line output is
/// relayed verbatim into assistant text (`"Files in cwd:\n<bash
/// output with embedded \n>"`), the previous CommonMark-spec soft-
/// break-as-space behaviour collapsed every line into one wrapped
/// paragraph. Terminal markdown (mdcat / glow / bat) renders soft
/// breaks as line breaks and lets the wrap pass do its own
/// word/char wrapping; that's the convention this asserts.
#[test]
fn soft_break_in_paragraph_emits_newline_not_space() {
    let r = render_to_styled_chars("line one\nline two", None);
    let s: String = r.iter().map(|c| c.ch).collect();
    assert!(
        s.contains("line one\nline two"),
        "single-newline paragraph should keep the row break, got {s:?}"
    );
    assert!(
        !s.contains("line one line two"),
        "soft break collapsed to space — bug-A regression: {s:?}"
    );
}

#[test]
fn nested_list_indents_inner_items() {
    let r = render_to_styled_chars("- outer\n  - inner", None);
    let s: String = r.iter().map(|c| c.ch).collect();
    // The inner item should be indented (two leading spaces before
    // the marker for nesting depth 1).
    assert!(s.contains("- outer"));
    assert!(s.contains("  - inner"));
}

#[test]
fn empty_input_produces_empty_output() {
    assert!(render_to_styled_chars("", None).is_empty());
}

#[test]
fn gfm_table_renders_with_padded_columns_and_header_divider() {
    // Verify the v2 table renderer pads cells out to the natural
    // column width so columns line up vertically, drops a Unicode
    // header divider between header and body, and uses `│` as the
    // vertical separator.
    let src = "| Tool | Purpose |\n| --- | --- |\n| read_file | reads files |\n";
    let r = render_to_styled_chars(src, None);
    let s: String = r.iter().map(|c| c.ch).collect();
    // Column widths: max("Tool", "read_file") = 9; max("Purpose",
    // "reads files") = 11. Cells are wrapped with ` ... ` padding,
    // the row borders are `│` glyphs.
    assert!(
        s.contains("│ Tool      │ Purpose     │\n"),
        "header should be padded out to column widths, got: {s:?}"
    );
    assert!(
        s.contains("├───────────┼─────────────┤\n"),
        "header divider missing or wrong, got: {s:?}"
    );
    assert!(
        s.contains("│ read_file │ reads files │\n"),
        "body row should be padded, got: {s:?}"
    );
}

#[test]
fn gfm_table_wraps_cells_when_constrained_to_available_width() {
    // Caller advertises an 80-col budget. A cell wider than the
    // proportional share for its column wraps to multiple visual
    // lines; the other column on the same logical row pads blank so
    // the table stays aligned. No row exceeds the 80-col budget.
    let long = "the quick brown fox jumps over the lazy dog and then keeps on running for several more lines worth of words";
    let src = format!("| short | long |\n| --- | --- |\n| a | {long} |\n");
    let r = super::render_to_styled_chars(&src, None, Some(80));
    let s: String = r.iter().map(|c| c.ch).collect();
    // Body row spans more than one visual line: at least one row
    // must have its short-cell column padded blank as a
    // wrap-continuation. Find a `│ a` line and confirm at least one
    // following row has the short-cell column entirely whitespace.
    let lines: Vec<&str> = s.lines().collect();
    let body_row = lines
        .iter()
        .position(|l| l.starts_with("│ a"))
        .expect("body row with short cell `a` should exist");
    let continuation = lines.get(body_row + 1).copied().unwrap_or_default();
    // Continuation: starts with `│`, then whitespace-only short
    // column, then `│`, then more content.
    let short_col_blank = continuation
        .strip_prefix('│')
        .and_then(|tail| tail.find('│').map(|idx| (tail, idx)))
        .map(|(tail, idx)| tail[..idx].chars().all(char::is_whitespace))
        .unwrap_or(false);
    assert!(
        short_col_blank,
        "expected wrap-continuation row with blank short cell, got lines: {lines:?}"
    );
    for line in s.lines() {
        if line.starts_with('│') || line.starts_with('├') {
            let w: usize = line.chars().map(char_display_width).sum();
            assert!(w <= 80, "row {line:?} exceeded budget 80, was {w}");
        }
    }
}

#[test]
fn table_shrinks_proportionally_to_fit_available_width() {
    // 5-column reference table modelled on the markdown screenshot
    // bug: per-column natural widths sum well above 80 cols once you
    // add separators. Caller advertises an 80-col budget — the
    // renderer must shrink columns proportionally to fit.
    let src = "\
| Tool | Purpose | Notes | Owner | Status |
| --- | --- | --- | --- | --- |
| read_file | reads file contents from disk | safe and idempotent | platform | stable |
| write_file | writes contents to disk path | mutating side effects | platform | stable |
| run_shell | runs a shell command on host | dangerous, sandboxed only | infra | beta |
";
    let r = super::render_to_styled_chars(src, None, Some(80));
    let s: String = r.iter().map(|c| c.ch).collect();
    for line in s.lines() {
        if line.starts_with('│') || line.starts_with('├') {
            let w: usize = line.chars().map(char_display_width).sum();
            assert!(
                w <= 80,
                "row exceeded available_width 80: width={w} line={line:?}"
            );
        }
    }
    // And the table must actually appear (not collapse to nothing).
    assert!(s.contains("│"), "table renderer produced no border glyphs");
    assert!(s.contains("├"), "table renderer produced no header divider");
}

#[test]
fn table_falls_back_to_natural_width_when_unconstrained() {
    // No available_width → no proportional shrink; columns sit at
    // their natural width. The header row should match the historical
    // tight-padding output, confirming the no-cap behaviour.
    let src = "| Tool | Purpose |\n| --- | --- |\n| read_file | reads files |\n";
    let r = super::render_to_styled_chars(src, None, None);
    let s: String = r.iter().map(|c| c.ch).collect();
    assert!(
        s.contains("│ Tool      │ Purpose     │\n"),
        "unconstrained header should keep natural widths, got: {s:?}"
    );
}

#[test]
fn block_elements_have_consistent_leading_newline() {
    // Every block boundary must carry exactly `\n\n` before it (the
    // first block has no leading separator). Render a doc with one
    // of every block kind in sequence and check each transition has
    // exactly one blank line — no missing separators, no doubled
    // trailing newlines from a previous block.
    let src = "\
# Header

para text

| a | b |
| --- | --- |
| 1 | 2 |

```
code
```

> quoted

- list item

---
";
    let r = super::render_to_styled_chars(src, None, None);
    let s: String = r.iter().map(|c| c.ch).collect();
    // Boundary phrase pairs: the prefix (last few chars of preceding
    // block) and the start glyph of the next block. Each pair must
    // appear with `\n\n` (not more) somewhere between them.
    let boundaries = [
        ("Header", "para text"),
        ("para text", "│"), // paragraph → table
        ("─┤", "code"),     // table-divider → code (header divider just before code body)
        ("code", "▎"),      // code block → blockquote
        ("quoted", "-"),    // blockquote → list
        ("list item", "─"), // list → horizontal rule (rendered as `─`-fill)
    ];
    for (a, b) in boundaries {
        let ai = s
            .find(a)
            .unwrap_or_else(|| panic!("prefix {a:?} not found in {s:?}"));
        let after_a = &s[ai + a.len()..];
        let bi_rel = after_a
            .find(b)
            .unwrap_or_else(|| panic!("suffix {b:?} not found after {a:?} in {s:?}"));
        let between = &after_a[..bi_rel];
        assert!(
            between.contains("\n\n"),
            "expected `\\n\\n` between {a:?} and {b:?}, got between={between:?}"
        );
        assert!(
            !between.contains("\n\n\n"),
            "unexpected triple-newline between {a:?} and {b:?}, got between={between:?}"
        );
    }
}

#[test]
fn strikethrough_body_picks_up_themed_style() {
    // pulldown-cmark's Strikethrough extension is enabled via
    // Options::all() — `~~deleted~~` becomes a Tag::Strikethrough
    // inline. The walker maps the run to the theme's
    // `strikethrough` entry; with a themed entry, the inner chars
    // carry the strikethrough attribute.
    let strike = Style {
        strikethrough: true,
        ..Style::default()
    };
    let theme = MarkdownTheme {
        strikethrough: Some(strike),
        ..MarkdownTheme::default()
    };
    let r = render_to_styled_chars("~~gone~~", Some(&theme));
    let g = r.iter().find(|c| c.ch == 'g').expect("g present");
    assert!(
        g.style.strikethrough,
        "themed strikethrough should mark the inner text",
    );
}

#[test]
fn strikethrough_without_theme_entry_stays_neutral() {
    // No theme → neutral output, exactly as bold/italic without
    // theme entries. Confirms the no-default-theme contract.
    let r = render_to_styled_chars("~~gone~~", None);
    for c in &r {
        assert_eq!(c.style, Style::default());
    }
}
