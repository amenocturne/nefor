use super::*;

#[test]
fn mixed_line_navigation_selection_and_next_edits_keep_boundaries() {
    for width in [0, 20] {
        for (value, cursor, down) in [("a\nЖ😀", 1, true), ("Ж😀\na", "Ж😀\na".len(), false)]
        {
            for extend in [false, true] {
                let mut state = TextInputState::default();
                state.replace_value(value);
                state.cursor = cursor;
                state.viewport_width = width;
                if down {
                    state.move_down(extend);
                } else {
                    state.move_up(extend);
                }
                assert!(state.last_value.is_char_boundary(state.cursor));
                if let Some(anchor) = state.selection_anchor {
                    assert!(state.last_value.is_char_boundary(anchor));
                }
                for edit in 0..4 {
                    let mut next = state.clone();
                    match edit {
                        0 => {
                            next.insert_char('x');
                        }
                        1 => {
                            next.delete_forward();
                        }
                        2 => {
                            next.delete_word_backward();
                        }
                        _ => {
                            next.delete_word_forward();
                        }
                    }
                    assert!(next.last_value.is_char_boundary(next.cursor));
                    if let Some(anchor) = next.selection_anchor {
                        assert!(next.last_value.is_char_boundary(anchor));
                    }
                }
            }
        }
    }
}

#[test]
fn sync_seeds_baseline_and_lands_cursor_at_end() {
    // First sync ever — going from "" to "hello" counts as an
    // external value install, so the cursor lands at the end. This
    // matches browser semantics for `<input value="...">`: the
    // caret starts past the prefilled text, ready to append.
    let mut st = TextInputState::default();
    st.replace_value("hello");
    assert_eq!(st.last_value, "hello");
    assert_eq!(st.cursor, 5);
}

#[test]
fn sync_moves_cursor_to_end_when_value_shrinks() {
    // External value rewrite → cursor jumps to end of the new value.
    // Browser-input semantics: replacing `.value` doesn't preserve
    // the caret position from the old string.
    let mut st = TextInputState::default();
    st.replace_value("hello");
    st.cursor = 5;
    st.replace_value("hi");
    assert_eq!(st.cursor, 2, "cursor at end of new value");
}

#[test]
fn external_value_change_moves_cursor_to_end() {
    // Autocomplete scenario: user typed `/mo` (cursor=3), Lua rewrote
    // value to `/model ` (length 7) on Tab. Cursor must follow to
    // the end of the new value so the next keystroke appends.
    let mut st = TextInputState::default();
    st.replace_value("/mo");
    st.cursor = 3;
    st.replace_value("/model ");
    assert_eq!(
        st.cursor,
        "/model ".len(),
        "external rewrite (autocomplete) jumps cursor to end of new value"
    );
    assert!(
        st.selection_anchor.is_none(),
        "selection drops on external rewrite"
    );
}

#[test]
fn sync_drops_selection_on_external_value_change() {
    let mut st = TextInputState::default();
    st.replace_value("hello");
    st.cursor = 4;
    st.selection_anchor = Some(1);
    st.replace_value("world!");
    assert!(
        st.selection_anchor.is_none(),
        "selection drops since old anchor doesn't map onto the new content"
    );
    assert_eq!(st.cursor, 6);
}

#[test]
fn sync_keeps_cursor_when_value_unchanged() {
    let mut st = TextInputState::default();
    st.replace_value("hello");
    st.cursor = 3;
    st.replace_value("hello");
    assert_eq!(st.cursor, 3, "cursor preserved when value stable");
}

#[test]
fn next_prev_char_boundary_skip_multibyte() {
    let s = "aé"; // 'a' (1 byte) + 'é' (2 bytes) = 3 bytes total.
    assert_eq!(next_char_boundary(s, 0), 1);
    assert_eq!(next_char_boundary(s, 1), 3);
    assert_eq!(prev_char_boundary(s, 3), 1);
    assert_eq!(prev_char_boundary(s, 1), 0);
}

#[test]
fn line_helpers_split_on_newline() {
    let s = "abc\ndef\nghi";
    assert_eq!(line_start(s, 5), 4); // inside "def"
    assert_eq!(line_end(s, 5), 7); // up to next \n
}

#[test]
fn selection_range_orders_endpoints() {
    let mut st = TextInputState {
        last_value: "hello".into(),
        cursor: 1,
        selection_anchor: Some(4),
        ..TextInputState::default()
    };
    assert_eq!(st.selection_range(), Some((1, 4)));
    st.cursor = 4;
    st.selection_anchor = Some(1);
    assert_eq!(st.selection_range(), Some((1, 4)));
}

fn st(value: &str, cursor: usize) -> TextInputState {
    TextInputState {
        last_value: value.into(),
        cursor,
        ..TextInputState::default()
    }
}

#[test]
fn insert_char_appends_at_cursor() {
    let mut s = st("hello", 5);
    let out = s.insert_char('!');
    assert_eq!(out.as_deref(), Some("hello!"));
    assert_eq!(s.last_value, "hello!");
    assert_eq!(s.cursor, 6);
}

#[test]
fn insert_str_replaces_selection() {
    let mut s = st("hello", 1);
    s.selection_anchor = Some(4);
    let out = s.insert_str("XX");
    assert_eq!(out.as_deref(), Some("hXXo"));
    assert_eq!(s.cursor, 3);
    assert!(s.selection_anchor.is_none());
}

#[test]
fn backspace_removes_previous_char() {
    let mut s = st("hello", 5);
    let out = s.backspace();
    assert_eq!(out.as_deref(), Some("hell"));
    assert_eq!(s.cursor, 4);
}

#[test]
fn backspace_at_start_is_noop() {
    let mut s = st("hello", 0);
    let out = s.backspace();
    assert!(out.is_none());
    assert_eq!(s.last_value, "hello");
}

#[test]
fn backspace_with_selection_deletes_selection() {
    let mut s = st("hello", 4);
    s.selection_anchor = Some(1);
    let out = s.backspace();
    assert_eq!(out.as_deref(), Some("ho"));
    assert_eq!(s.cursor, 1);
}

#[test]
fn delete_forward_removes_next_char() {
    let mut s = st("hello", 0);
    let out = s.delete_forward();
    assert_eq!(out.as_deref(), Some("ello"));
    assert_eq!(s.cursor, 0);
}

#[test]
fn delete_forward_at_end_is_noop() {
    let mut s = st("hello", 5);
    let out = s.delete_forward();
    assert!(out.is_none());
}

#[test]
fn move_left_decrements_cursor() {
    let mut s = st("hello", 3);
    s.move_left(false);
    assert_eq!(s.cursor, 2);
    assert!(s.selection_anchor.is_none());
}

#[test]
fn move_right_with_shift_extends_selection() {
    let mut s = st("hello", 1);
    s.move_right(true);
    assert_eq!(s.cursor, 2);
    assert_eq!(s.selection_anchor, Some(1));
    s.move_right(true);
    assert_eq!(s.cursor, 3);
    assert_eq!(s.selection_anchor, Some(1));
}

#[test]
fn move_left_without_shift_clears_selection() {
    let mut s = st("hello", 4);
    s.selection_anchor = Some(1);
    s.move_left(false);
    assert_eq!(s.cursor, 3);
    assert!(s.selection_anchor.is_none());
}

#[test]
fn home_end_jump_within_line() {
    let mut s = st("abc\ndef", 5);
    s.move_to_line_start(false);
    assert_eq!(s.cursor, 4);
    s.move_to_line_end(false);
    assert_eq!(s.cursor, 7);
}

#[test]
fn select_all_anchors_at_zero() {
    let mut s = st("abc", 1);
    s.select_all();
    assert_eq!(s.selection_range(), Some((0, 3)));
}

// ── Readline editing chords (Ctrl+U/K/W, Alt+Backspace/Delete/arrows) ─

#[test]
fn delete_to_line_start_kills_prefix() {
    let mut s = st("hello world", 6); // cursor at 'w'
    let outcome = s.delete_to_line_start();
    assert_eq!(s.last_value, "world");
    assert_eq!(s.cursor, 0);
    assert_eq!(outcome.as_deref(), Some("world"));
}

#[test]
fn delete_to_line_start_at_start_is_noop() {
    let mut s = st("hello", 0);
    let outcome = s.delete_to_line_start();
    assert!(outcome.is_none());
    assert_eq!(s.last_value, "hello");
}

#[test]
fn delete_to_line_end_kills_suffix() {
    let mut s = st("hello world", 5); // cursor at space
    let outcome = s.delete_to_line_end();
    assert_eq!(s.last_value, "hello");
    assert_eq!(s.cursor, 5);
    assert_eq!(outcome.as_deref(), Some("hello"));
}

#[test]
fn delete_to_line_end_preserves_trailing_newline() {
    // Multi-line: cursor mid-line should kill to newline but keep it.
    let mut s = st("hello\nworld", 3); // cursor in "hello"
    let _ = s.delete_to_line_end();
    assert_eq!(s.last_value, "hel\nworld");
}

#[test]
fn delete_word_backward_skips_whitespace_then_word() {
    let mut s = st("foo bar baz", 11); // cursor at end
    let _ = s.delete_word_backward();
    assert_eq!(s.last_value, "foo bar ");
    assert_eq!(s.cursor, 8);
}

#[test]
fn delete_word_backward_with_trailing_spaces_eats_them() {
    let mut s = st("foo   ", 6);
    let _ = s.delete_word_backward();
    assert_eq!(s.last_value, "");
}

#[test]
fn delete_word_backward_at_zero_is_noop() {
    let mut s = st("abc", 0);
    let outcome = s.delete_word_backward();
    assert!(outcome.is_none());
    assert_eq!(s.last_value, "abc");
}

#[test]
fn delete_word_forward_drops_next_word() {
    let mut s = st("foo bar baz", 0);
    let _ = s.delete_word_forward();
    assert_eq!(s.last_value, " bar baz");
    assert_eq!(s.cursor, 0);
}

#[test]
fn move_word_left_jumps_to_previous_word_start() {
    let mut s = st("foo bar baz", 11);
    let _ = s.move_word_left(false);
    assert_eq!(s.cursor, 8); // start of "baz"
    let _ = s.move_word_left(false);
    assert_eq!(s.cursor, 4); // start of "bar"
}

#[test]
fn move_word_right_jumps_past_next_word_end() {
    let mut s = st("foo bar baz", 0);
    let _ = s.move_word_right(false);
    assert_eq!(s.cursor, 3); // end of "foo"
    let _ = s.move_word_right(false);
    assert_eq!(s.cursor, 7); // end of "bar"
}

#[test]
fn word_boundary_handles_punctuation_as_separator() {
    // Punctuation is not a word char, so it acts as a boundary.
    let mut s = st("a-b-c", 5);
    let _ = s.delete_word_backward();
    assert_eq!(s.last_value, "a-b-");
}

#[test]
fn word_boundary_handles_underscore_as_word_char() {
    // Underscore counts as a word char (readline default class).
    let mut s = st("foo_bar", 7);
    let _ = s.delete_word_backward();
    assert_eq!(
        s.last_value, "",
        "underscore-joined identifier deletes as one word"
    );
}

#[test]
fn move_up_down_preserves_column() {
    let mut s = st("hello\nworld", 3);
    s.move_down(false);
    assert_eq!(s.cursor, 9, "column 3 on second line");
    s.move_up(false);
    assert_eq!(s.cursor, 3);
}

#[test]
fn move_up_clamps_to_short_line() {
    let mut s = st("ab\nhello", 7); // cursor at 'l' (col 4)
    s.move_up(false);
    assert_eq!(s.cursor, 2, "clamped to end of short line");
}

#[test]
fn undo_after_insert_restores_value() {
    let mut s = st("hello", 5);
    s.insert_char('!');
    let out = s.undo();
    assert_eq!(out.as_deref(), Some("hello"));
    assert_eq!(s.last_value, "hello");
    assert_eq!(s.cursor, 5);
}

#[test]
fn redo_replays_undone_edit() {
    let mut s = st("hello", 5);
    s.insert_char('!');
    s.undo();
    let out = s.redo();
    assert_eq!(out.as_deref(), Some("hello!"));
    assert_eq!(s.last_value, "hello!");
    assert_eq!(s.cursor, 6);
}

#[test]
fn undo_stack_caps_at_history_cap() {
    let mut s = st("", 0);
    for _ in 0..(HISTORY_CAP + 10) {
        s.insert_char('x');
    }
    assert!(s.undo.len() <= HISTORY_CAP);
}

#[test]
fn allows_newline_insert_only_above_one() {
    assert!(!allows_newline_insert(1));
    assert!(allows_newline_insert(2));
    assert!(allows_newline_insert(8));
}

#[test]
fn insert_str_handles_multibyte() {
    let mut s = st("aé", 3);
    let out = s.insert_char('ö');
    assert_eq!(out.as_deref(), Some("aéö"));
    assert_eq!(s.cursor, 5, "byte cursor advances by 2 for ö");
}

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
