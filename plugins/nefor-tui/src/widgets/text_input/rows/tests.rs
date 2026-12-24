use super::*;

// ── Soft-wrap (multi-line text_input) ────────────────────────────

#[test]
fn wrap_value_short_line_emits_one_row() {
    let rows = wrap_value("hi", 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].start_byte, 0);
    assert_eq!(rows[0].end_byte, 2);
    assert_eq!(rows[0].width, 2);
}

#[test]
fn wrap_value_word_wraps_at_viewport_width() {
    // "hello world foo bar" wrapped to 11 cells.
    // Greedy word-wrap: "hello world" (11) | " foo bar" → "foo bar"
    // (the leading whitespace at a line break is consumed).
    let rows = wrap_value("hello world foo bar", 11);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        &"hello world foo bar"[rows[0].start_byte..rows[0].end_byte],
        "hello world"
    );
    assert!(rows[1].start_byte > 0);
    assert!(!rows[1].terminated_by_newline);
}

#[test]
fn wrap_value_visible_count_grows_then_clamps() {
    // Soft-wrap: line of "abcd efgh ijkl mnop qrst" at width=9 ought
    // to produce more than one row.
    let value = "abcd efgh ijkl mnop qrst";
    let single = soft_wrapped_line_count(value, 100);
    assert_eq!(single, 1, "wide viewport keeps one row");
    let many = soft_wrapped_line_count(value, 9);
    assert!(many >= 3, "narrow viewport produces multiple rows: {many}");
}

#[test]
fn wrap_value_respects_hard_newlines() {
    let rows = wrap_value("a\nbc\n", 100);
    // Three rows: "a", "bc", "" — the trailing newline emits an
    // empty cursor-target row.
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[0].terminated_by_newline);
    assert!(rows[1].terminated_by_newline);
    assert_eq!(rows[2].start_byte, 5);
    assert_eq!(rows[2].end_byte, 5);
}

#[test]
fn wrap_value_long_word_char_wraps() {
    // Single token wider than the viewport — must char-wrap.
    let rows = wrap_value("abcdefghij", 4);
    assert!(rows.len() >= 3, "{rows:?}");
    // Total bytes covered equals input length.
    let covered: usize = rows.iter().map(|r| r.end_byte - r.start_byte).sum();
    // First row has no implicit gap; sum may equal len precisely
    // because no whitespace is dropped.
    assert!(covered >= 10);
}

#[test]
fn cursor_in_wrap_maps_byte_to_visual_position() {
    let value = "hello world foo bar";
    let rows = wrap_value(value, 11);
    // Cursor right after "hello" → row 0, col 5.
    let pos = cursor_in_wrap_for(value, &rows, 5);
    assert_eq!(pos, (0, 5));
    // Cursor at end → final row, end col.
    let end = cursor_in_wrap_for(value, &rows, value.len());
    assert_eq!(end.0, rows.len() - 1);
}

#[test]
fn cursor_in_wrap_with_hard_newline_lands_on_post_row() {
    let value = "abc\ndef";
    let rows = wrap_value(value, 100);
    // Cursor at offset 4 (start of "def") → row 1, col 0.
    let pos = cursor_in_wrap_for(value, &rows, 4);
    assert_eq!(pos, (1, 0));
}

#[test]
fn byte_offset_for_visual_clamps_to_short_row() {
    let value = "hello world foo bar";
    let rows = wrap_value(value, 11);
    // Try column 20 on row 1 — must clamp to row's end.
    let off = byte_offset_for_visual(value, &rows, 1, 20);
    assert_eq!(off, rows[1].end_byte);
}

#[test]
fn byte_offset_for_visual_round_trips_with_cursor_in_wrap() {
    let value = "abcdef ghi jklmno pqrstu";
    let rows = wrap_value(value, 8);
    for cursor in [0, 3, 7, 11, value.len()] {
        let (row, col) = cursor_in_wrap_for(value, &rows, cursor);
        let back = byte_offset_for_visual(value, &rows, row, col);
        assert_eq!(back, cursor, "round-trip failed @ cursor={cursor}");
    }
}
