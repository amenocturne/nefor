use super::*;

fn markdown(source: &str) -> Value {
    json!({"kind": "markdown", "source": source})
}

/// The bytes of `source` drawn by a theme.
fn themed(theme: Value, source: &str) -> String {
    drawn(12, 4, with(markdown(source), json!({"theme": theme})))
}

#[test]
fn blocks_are_separated_by_one_blank_row() {
    let source = "\
# Header
a <b>line</b>
the next line

- one
- two
  - inner

1. first
2. second

- [x] done

> quoted

| a | b |
| --- | --- |
| 1 | 2 |

---
";
    let expected = "\
Header

a <b>line</b>
the next line

- one
- two

  - inner

1. first
2. second

- [x] done

▎ quoted

│ a │ b │
├───┼───┤
│ 1 │ 2 │

────────────────────";
    assert_eq!(shown(20, 30, markdown(source)), expected);
    assert_eq!(shown(20, 3, markdown("")), "");
}

#[test]
fn an_element_is_drawn_in_the_style_of_the_theme() {
    let bold = json!({"bold": true});
    for (element, source, expected) in [
        ("bold", "a **b** c", "\x1b[0ma \x1b[0;1mb\x1b[0m c"),
        ("italic", "a _b_ c", "\x1b[0ma \x1b[0;1mb\x1b[0m c"),
        ("strikethrough", "a ~~b~~ c", "\x1b[0ma \x1b[0;1mb\x1b[0m c"),
        ("code", "a `b` c", "\x1b[0ma \x1b[0;1mb\x1b[0m c"),
        ("link", "a [b](c) d", "\x1b[0ma \x1b[0;1mb\x1b[0m d"),
        ("list_marker", "- a", "\x1b[0;1m- \x1b[0ma"),
        ("blockquote", "> a", "\x1b[0;1m▎ \x1b[0ma"),
    ] {
        let bytes = themed(json!({element: bold}), source);
        assert!(bytes.contains(expected), "{element}: {bytes:?}");
        let plain = themed(json!({}), source);
        assert!(!plain.contains("\x1b[0;"), "{element}: {plain:?}");
    }
    for level in 1..=6 {
        let mut headings = vec![json!({}); 6];
        headings[level - 1] = bold.clone();
        let source = format!("{} a", "#".repeat(level));
        let bytes = themed(json!({"headings": headings}), &source);
        assert!(bytes.contains("\x1b[0;1ma\x1b[0m "), "{level}: {bytes:?}");
    }
    let marked = json!({"bold": true, "prefix": "●"});
    let theme = json!({"headings": vec![marked; 6], "italic": {"italic": true}});
    let bytes = themed(theme, "## a _b_");
    assert!(bytes.contains("\x1b[0;1m● a \x1b[0;1;3mb"), "{bytes:?}");
    let both = json!({"strikethrough": {"strikethrough": true}, "bold": bold});
    let bytes = themed(both, "~~**a**~~");
    assert!(bytes.contains("\x1b[0;1;9ma"), "{bytes:?}");
}

#[test]
fn code_has_its_background_over_the_whole_row() {
    let code = json!({"bg": "#070707"});
    let bytes = themed(json!({"code_block": code}), "```\nx = 1\n  y\n```");
    assert!(
        bytes.contains("\x1b[0;48;2;7;7;7mx = 1       \x1b[0m"),
        "{bytes:?}"
    );
    assert!(
        bytes.contains("\x1b[0;48;2;7;7;7m  y         \x1b[0m"),
        "{bytes:?}"
    );
}

#[test]
fn a_wide_table_is_made_to_fit() {
    let source = "\
| Tool | Purpose |
| --- | --- |
| read_file | reads file contents from disk |
| b | 你好 |
";
    let expected = "\
│ Tool      │ Purpose                       │
├───────────┼───────────────────────────────┤
│ read_file │ reads file contents from disk │
│ b         │ 你好                          │";
    assert_eq!(shown(60, 6, markdown(source)), expected);

    let narrow = "\
│ Tool │ Purpose       │
├──────┼───────────────┤
│ read │ reads file    │
│ _fil │ contents from │
│ e    │ disk          │";
    let narrowed = shown(25, 6, markdown(source));
    assert!(narrowed.starts_with(narrow), "{narrowed}");

    // Every column gives up some of its width.
    let long = "some longer words in a cell";
    let source = format!("| a | b | c | d |\n| - | - | - | - |\n| 1 | {long} | {long} | {long} |");
    let table = shown(50, 9, markdown(&source));
    assert!(table.lines().count() > 3, "{table}");
    for row in table.lines() {
        assert_eq!(row.chars().count(), 50, "{table}");
    }

    // A row is as high as its highest cell.
    let source = "| a | b |\n| --- | --- |\n| one two six | 1 |";
    let expected = "\
│ a    │ b    │
├──────┼──────┤
│ one  │ 1    │
│ two  │      │
│ six  │      │";
    assert_eq!(shown(15, 9, markdown(source)), expected);

    let source = "| a | b |\n| --- | --- |\n| ⚠️ x | 1 |\n| ✅ | 2 |";
    let expected = "\
│ a   │ b │
├─────┼───┤
│ ⚠ x │ 1 │
│ ✅  │ 2 │";
    assert_eq!(shown(15, 9, markdown(source)), expected);
}

/// Whatever has no look of its own must not vanish: a reader couldn't know that it was there.
#[test]
fn what_is_not_drawn_is_shown_as_it_was_written() {
    for source in [
        "if $x_1 < \\{y\\}$ then",
        "$$\n\\frac{a}{b}\n$$",
        "costs $5 and $6",
        "as said[^1] before\n\n[^1]: by the source\n\n[^b]: https://b.example",
        "a Vec<T> and <b>bold</b><!-- note -->",
        "text\n\n<div>\n  x\n</div>\n\ntext",
        "- <hr>\n- b",
        "run --all \"quoted\" ...",
        "H~2~O, x^2^, ~5~ and [[ -f x ]]",
        "see ![a *b*](c.png \"d\") and []() and [](e)",
        "[error]: failed\n\ntext\n\n[note]: x",
        "- [error]: failed\n- b",
        "term\n: definition",
        "[!NOTE]\nbe careful",
        "if \\(x\\) or \\[x\\] then",
        "\\(\\{a*b\\}\\,\\) and c*, \\[a",
        "\\[\n\\mathbf{x}_{i} + \\mathbf{y}_{j} \\\\\n+ c\n\\]\n\nd",
        "- a \\(b*c\\)\n- b*",
        "in C:\\{id} say \\\"hi\\\" to \\d",
    ] {
        assert_eq!(shown(60, 20, markdown(source)), source);
    }
    assert_eq!(shown(60, 3, markdown("# A {#id}")), "A {#id}");
    assert_eq!(
        shown(60, 3, markdown("---\na: b")).lines().last(),
        Some("a: b")
    );
    let escaped = r"\*a\* \_b\_ \# \` 1\. \<c> \~ \$ \| \& \\ and `\(d\)`";
    let read = r"*a* _b_ # ` 1. <c> ~ $ | & \ and \(d\)";
    assert_eq!(shown(60, 3, markdown(escaped)), read);
    // An address that a link uses is behind that link.
    assert_eq!(shown(60, 3, markdown("see [A][a]\n\n[a]: b")), "see A");
}

#[test]
fn cells_behind_the_last_column_are_shown_in_it() {
    let source = "| a | b |\n| - | - |\n| 1 | ls | `wc` |\n| 2 |";
    let expected = "\
│ a │ b         │
├───┼───────────┤
│ 1 │ ls | `wc` │
│ 2 │           │";
    assert_eq!(shown(40, 6, markdown(source)), expected);
}
