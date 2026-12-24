use super::*;

#[test]
fn ellipsis_marks_end_overflow_with_display_width_accounting() {
    assert_eq!(
        wrap_text("semantic-projection", 10, WrapMode::Ellipsis),
        vec!["semantic-…"]
    );
    assert_eq!(
        wrap_text("语义workflow", 7, WrapMode::Ellipsis),
        vec!["语义wo…"]
    );
    assert_eq!(wrap_text("你", 1, WrapMode::Ellipsis), vec!["…"]);
}

#[test]
fn tail_wrap_preserves_the_end_with_display_width_accounting() {
    assert_eq!(
        wrap_text("prefix/useful/file.rs", 14, WrapMode::Tail),
        vec!["useful/file.rs"]
    );
    assert_eq!(
        wrap_text("你你/useful.rs", 11, WrapMode::Tail),
        vec!["/useful.rs"]
    );
}

#[test]
fn tail_ellipsis_marks_only_overflow_and_uses_its_allocation() {
    assert_eq!(
        wrap_text("prefix/useful/file.rs", 15, WrapMode::TailEllipsis),
        vec!["…useful/file.rs"]
    );
    assert_eq!(
        wrap_text("prefix/useful/file.rs", 21, WrapMode::TailEllipsis),
        vec!["prefix/useful/file.rs"]
    );
    assert_eq!(
        wrap_text("你/file.rs", 1, WrapMode::TailEllipsis),
        vec!["…"]
    );
    assert_eq!(
        wrap_text("你你/useful.rs", 12, WrapMode::TailEllipsis),
        vec!["…/useful.rs"]
    );
}

#[test]
fn wrap_word_splits_on_word_boundary() {
    let rows = wrap_text("hello world", 6, WrapMode::Word);
    assert_eq!(rows, vec!["hello ".to_string(), "world".to_string()]);
}

#[test]
fn wrap_word_keeps_intact_when_fits() {
    let rows = wrap_text("hello", 10, WrapMode::Word);
    assert_eq!(rows, vec!["hello".to_string()]);
}

#[test]
fn wrap_word_falls_back_to_char_wrap_for_oversized_word_at_line_start() {
    // A single word longer than the line should char-wrap instead of
    // overflowing — this case the old implementation already handled.
    let rows = wrap_text("abcdefghij", 4, WrapMode::Word);
    assert_eq!(
        rows,
        vec!["abcd".to_string(), "efgh".to_string(), "ij".to_string(),]
    );
}

#[test]
fn wrap_word_char_wraps_oversized_word_after_mid_line_flush() {
    // Regression: a normal-sized word fills part of the line, then a
    // word longer than the limit follows. The previous implementation
    // flushed the line, then extended `current` with the long word
    // unchanged — producing a row that overflowed `limit`. The fix
    // reorders the checks so the flushed-to-empty state goes through
    // the char-wrap fallback.
    let rows = wrap_text("hi superlongword", 6, WrapMode::Word);
    assert_eq!(
        rows,
        vec![
            "hi ".to_string(),
            "superl".to_string(),
            "ongwor".to_string(),
            "d".to_string(),
        ]
    );
    // No row exceeds the 6-char limit.
    for row in &rows {
        assert!(row.chars().count() <= 6, "row {row:?} exceeded limit");
    }
}

#[test]
fn wrap_char_breaks_anywhere() {
    let rows = wrap_text("abcdefg", 3, WrapMode::Char);
    assert_eq!(rows, vec!["abc", "def", "g"]);
}

#[test]
fn wrap_none_truncates() {
    let rows = wrap_text("abcdefghij", 4, WrapMode::None);
    assert_eq!(rows, vec!["abcd"]);
}

#[test]
fn explicit_newline_breaks_line() {
    let rows = wrap_text("a\nb", 10, WrapMode::Word);
    assert_eq!(rows, vec!["a", "b"]);
}
