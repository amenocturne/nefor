use super::*;
use crate::desc::{Alignment, Anchor, Dimension, MarkdownTheme, WidgetDescription, WrapMode};
use crate::reconciler::Reconciler;
use crate::render::FrameBuffer;
use crate::scrollable::ScrollableState;

fn text(content: &str) -> WidgetDescription {
    WidgetDescription::Text {
        content: content.into(),
        style: None,
        wrap: WrapMode::Word,
        key: None,
    }
}

fn cell_at(buf: &FrameBuffer, row: usize, col: usize) -> &str {
    buf.lines[row].cells[col].text.as_str()
}

fn paint_root(desc: WidgetDescription, w: u16, h: u16) -> FrameBuffer {
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(w, h);
    let root = rec.root.as_mut().unwrap();
    layout_and_paint(root, w, h, &mut buf);
    buf
}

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
fn text_layout_wraps_to_max_width() {
    let mut rec = Reconciler::new();
    rec.reconcile(text("hello world"));
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(6, 5));
    assert_eq!(s.height, 2);
    assert!(s.width <= 6);
}

#[test]
fn column_padding_text_positions_correctly() {
    let desc = WidgetDescription::Column {
        gap: 0,
        key: None,
        selectable: false,
        children: vec![WidgetDescription::Padding {
            top: 1,
            right: 0,
            bottom: 0,
            left: 2,
            child: Box::new(text("hi")),
            key: None,
        }],
    };
    let buf = paint_root(desc, 8, 3);
    assert_eq!(cell_at(&buf, 0, 0), " ", "top-left should be padding");
    assert_eq!(cell_at(&buf, 1, 0), " ", "left padding column is blank");
    assert_eq!(cell_at(&buf, 1, 1), " ", "left padding column is blank");
    assert_eq!(cell_at(&buf, 1, 2), "h", "h at offset (1, 2)");
    assert_eq!(cell_at(&buf, 1, 3), "i", "i follows");
    assert_eq!(cell_at(&buf, 1, 4), " ", "remaining row blank");
}

#[test]
fn column_with_gap_inserts_blank_row() {
    let desc = WidgetDescription::Column {
        gap: 1,
        key: None,
        selectable: false,
        children: vec![text("a"), text("b")],
    };
    let buf = paint_root(desc, 4, 4);
    assert_eq!(cell_at(&buf, 0, 0), "a");
    assert_eq!(cell_at(&buf, 1, 0), " ", "gap row");
    assert_eq!(cell_at(&buf, 2, 0), "b");
}

#[test]
fn padding_layout_returns_inner_plus_padding() {
    let desc = WidgetDescription::Padding {
        top: 1,
        right: 2,
        bottom: 3,
        left: 4,
        child: Box::new(text("x")),
        key: None,
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(20, 20));
    // text is 1×1 inside; padding adds (4+2, 1+3) = (6, 4) → 7 × 5.
    assert_eq!(
        s,
        Size {
            width: 7,
            height: 5
        }
    );
}

#[test]
fn align_offset_for_each_corner() {
    // 10×4 frame, 2×1 child.
    let cases = [
        (Alignment::TopLeft, (0, 0)),
        (Alignment::Top, (0, 4)),
        (Alignment::TopRight, (0, 8)),
        (Alignment::Left, (1, 0)),
        (Alignment::Center, (1, 4)),
        (Alignment::Right, (1, 8)),
        (Alignment::BottomLeft, (3, 0)),
        (Alignment::Bottom, (3, 4)),
        (Alignment::BottomRight, (3, 8)),
    ];
    for (a, (row, col)) in cases {
        assert_eq!(
            align_offset(a, 10, 4, 2, 1),
            (row, col),
            "alignment {a:?} mispositions"
        );
    }
}

#[test]
fn row_lays_children_horizontally_with_gap() {
    let desc = WidgetDescription::Row {
        gap: 1,
        key: None,
        children: vec![text("ab"), text("cd")],
    };
    let buf = paint_root(desc, 8, 1);
    assert_eq!(cell_at(&buf, 0, 0), "a");
    assert_eq!(cell_at(&buf, 0, 1), "b");
    assert_eq!(cell_at(&buf, 0, 2), " ", "gap column");
    assert_eq!(cell_at(&buf, 0, 3), "c");
    assert_eq!(cell_at(&buf, 0, 4), "d");
}

#[test]
fn row_layout_sums_children_widths_plus_gap() {
    let desc = WidgetDescription::Row {
        gap: 2,
        key: None,
        children: vec![text("xx"), text("yy"), text("zz")],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(40, 5));
    // 2 + 2 + 2 + 2 (gap) + 2 (gap) = 10 wide, max child height = 1.
    assert_eq!(s.width, 10);
    assert_eq!(s.height, 1);
}

#[test]
fn stack_overlays_children_with_later_on_top() {
    let desc = WidgetDescription::Stack {
        key: None,
        children: vec![text("aaa"), text("b")],
    };
    let buf = paint_root(desc, 5, 1);
    // First child paints "aaa" at col 0..3; second paints "b" at col 0,
    // overwriting the first cell. The remainder of "aaa" stays.
    assert_eq!(cell_at(&buf, 0, 0), "b", "later child wins position 0");
    assert_eq!(cell_at(&buf, 0, 1), "a");
    assert_eq!(cell_at(&buf, 0, 2), "a");
}

#[test]
fn stack_size_is_max_of_children() {
    let desc = WidgetDescription::Stack {
        key: None,
        children: vec![text("hi"), text("hello")],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(40, 5));
    // max(2, 5) wide, max(1, 1) tall
    assert_eq!(
        s,
        Size {
            width: 5,
            height: 1
        }
    );
}

fn expanded(child: WidgetDescription, flex: u16) -> WidgetDescription {
    WidgetDescription::Expanded {
        flex,
        fit: FlexFit::Tight,
        child: Box::new(child),
        key: None,
    }
}

fn spacer(flex: u16) -> WidgetDescription {
    WidgetDescription::Spacer { flex, key: None }
}

#[test]
fn row_with_one_expanded_takes_remaining_width() {
    // Row of 20 cols; "abc" (3) + expanded(text "x") → expanded gets 17.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![text("abc"), expanded(text(""), 1)],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(20, 1));
    // First child main = 3, expanded main = 17.
    assert_eq!(root.layout.flex_main_sizes, vec![3, 17]);
}

#[test]
fn loose_expanded_uses_natural_width_up_to_its_allotment() {
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![
            text("prefix "),
            WidgetDescription::Expanded {
                flex: 1,
                fit: FlexFit::Loose,
                child: Box::new(text("name")),
                key: None,
            },
            text(" (1/3)"),
        ],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let size = layout(root, Constraints::loose(30, 1));
    assert_eq!(root.layout.flex_main_sizes, vec![7, 4, 6]);
    assert_eq!(size.width, 17);
}

#[test]
fn loose_expanded_clips_to_its_allotment_when_content_is_long() {
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![
            text("prefix "),
            WidgetDescription::Expanded {
                flex: 1,
                fit: FlexFit::Loose,
                child: Box::new(text("a very long workflow name")),
                key: None,
            },
            text(" (1/3)"),
        ],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let size = layout(root, Constraints::loose(20, 1));
    assert_eq!(root.layout.flex_main_sizes, vec![7, 7, 6]);
    assert_eq!(size.width, 20);
}

#[test]
fn row_with_two_expanded_split_proportionally() {
    // Both flex=1 → equal split of 10 cols.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![expanded(text(""), 1), expanded(text(""), 1)],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(10, 1));
    // First gets 5; last (residual) gets the rest = 5.
    assert_eq!(root.layout.flex_main_sizes, vec![5, 5]);
}

#[test]
fn row_with_weighted_flex_distributes_unevenly() {
    // flex 1 + flex 3 → 25%/75% of 20 cols = 5 + 15.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![expanded(text(""), 1), expanded(text(""), 3)],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(20, 1));
    assert_eq!(root.layout.flex_main_sizes, vec![5, 15]);
}

#[test]
fn flex_residual_handed_to_last_child() {
    // 10 cols / 3 flex = 3 each, with 1 residual to last.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![
            expanded(text(""), 1),
            expanded(text(""), 1),
            expanded(text(""), 1),
        ],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(10, 1));
    assert_eq!(root.layout.flex_main_sizes, vec![3, 3, 4]);
}

#[test]
fn spacer_pushes_following_text_to_end() {
    // Row: "L" + spacer(1) + "R" inside 5 cols → "L   R".
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![text("L"), spacer(1), text("R")],
    };
    let buf = paint_root(desc, 5, 1);
    assert_eq!(cell_at(&buf, 0, 0), "L");
    assert_eq!(cell_at(&buf, 0, 1), " ");
    assert_eq!(cell_at(&buf, 0, 2), " ");
    assert_eq!(cell_at(&buf, 0, 3), " ");
    assert_eq!(cell_at(&buf, 0, 4), "R");
}

fn fill(ch: &str, style: Option<Style>) -> WidgetDescription {
    WidgetDescription::Fill {
        char: ch.into(),
        style,
        key: None,
    }
}

#[test]
fn fill_layout_claims_parent_max_constraints() {
    // Bare fill: layout returns the parent's max bounds on both
    // axes (greedy). Inside a row the user is expected to wrap the
    // row in `tui.constrained { max_height = 1 }` to keep a single
    // rule from bloating the row vertically.
    let desc = fill("─", None);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(12, 3));
    assert_eq!(
        s,
        Size {
            width: 12,
            height: 3
        }
    );
}

#[test]
fn fill_paints_char_across_assigned_rect() {
    // Bare fill — paint_root passes `loose(6, 1)` to the root,
    // fill claims max → 6×1 rect filled with `─`.
    let buf = paint_root(fill("─", None), 6, 1);
    for col in 0..6 {
        assert_eq!(cell_at(&buf, 0, col), "─", "col {col} should be filled");
    }
}

#[test]
fn fill_repeats_across_multiple_rows() {
    // Bare fill at the root claims the entire frame.
    let buf = paint_root(fill("─", None), 4, 2);
    for row in 0..2 {
        for col in 0..4 {
            assert_eq!(
                cell_at(&buf, row, col),
                "─",
                "({row},{col}) should be filled"
            );
        }
    }
}

#[test]
fn fill_propagates_style_to_painted_cells() {
    use crate::desc::Color;
    let red = Style {
        fg: Some(Color::Rgb(255, 0, 0)),
        ..Style::default()
    };
    let buf = paint_root(fill("─", Some(red)), 3, 1);
    for cell in &buf.lines[0].cells[..3] {
        assert_eq!(cell.style, red);
        assert_eq!(cell.text.as_str(), "─");
    }
}

#[test]
fn fill_inside_bordered_box_composition() {
    // The intended composition for a bordered input field:
    //   ╭───╮
    //   │ x │
    //   ╰───╯
    // Top/bot rows wrap in `constrained { max_height = 1 }` so
    // fill (which greedily claims the parent's max_height) doesn't
    // bloat the rule rows past 1 row tall.
    let row_with = |corners: (&str, &str)| {
        constrained(
            WidgetDescription::Row {
                gap: 0,
                key: None,
                children: vec![
                    text(corners.0),
                    expanded(fill("─", None), 1),
                    text(corners.1),
                ],
            },
            None,
            None,
            None,
            Some(1),
        )
    };
    let top = row_with(("╭", "╮"));
    let bot = row_with(("╰", "╯"));
    let mid = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![text("│"), expanded(text("x"), 1), text("│")],
    };
    let desc = WidgetDescription::Column {
        gap: 0,
        key: None,
        selectable: false,
        children: vec![top, mid, bot],
    };
    let buf = paint_root(desc, 5, 3);
    assert_eq!(cell_at(&buf, 0, 0), "╭");
    assert_eq!(cell_at(&buf, 0, 1), "─");
    assert_eq!(cell_at(&buf, 0, 2), "─");
    assert_eq!(cell_at(&buf, 0, 3), "─");
    assert_eq!(cell_at(&buf, 0, 4), "╮");
    assert_eq!(cell_at(&buf, 1, 0), "│");
    assert_eq!(cell_at(&buf, 1, 4), "│");
    assert_eq!(cell_at(&buf, 2, 0), "╰");
    assert_eq!(cell_at(&buf, 2, 1), "─");
    assert_eq!(cell_at(&buf, 2, 4), "╯");
}

#[test]
fn row_with_fill_side_and_multiline_content_stretches_fill() {
    // Cross-axis stretch: side bar = `tui.fill { char = "│" }`,
    // body = a 4-row text. Row's natural cross is 4 rows (from the
    // body). The fill, classified as cross-greedy, is re-measured
    // with `min_cross == max_cross == 4` and paints `│` on every
    // row. Without cross-axis stretch the side bar would only paint
    // at row 0, leaving rows 1..4 unbordered.
    let body = text("aaa\nbbb\nccc\nddd");
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![fill("│", None), expanded(body, 1), fill("│", None)],
    };
    let buf = paint_root(desc, 5, 4);
    for row in 0..4 {
        assert_eq!(
            cell_at(&buf, row, 0),
            "│",
            "left side bar must paint row {row}",
        );
        assert_eq!(
            cell_at(&buf, row, 4),
            "│",
            "right side bar must paint row {row}",
        );
    }
}

#[test]
fn column_with_fill_top_and_multiline_content_stretches_fill_horizontally() {
    // Symmetric to the row case: a column with two `tui.fill` bars
    // (one above, one below) and a 5-col body in the middle. Cross
    // axis here is horizontal; bars must paint across the full
    // column cross (5 cols), not collapse to 0.
    let desc = WidgetDescription::Column {
        gap: 0,
        key: None,
        selectable: false,
        children: vec![fill("─", None), expanded(text("hello"), 1), fill("─", None)],
    };
    let buf = paint_root(desc, 5, 3);
    for col in 0..5 {
        assert_eq!(cell_at(&buf, 0, col), "─", "top fill must paint col {col}",);
        assert_eq!(
            cell_at(&buf, 2, col),
            "─",
            "bottom fill must paint col {col}",
        );
    }
}

#[test]
fn row_with_only_greedy_children_uses_parent_max_cross() {
    // Edge case: every child is cross-greedy, so there is no
    // natural-cross signal. CSS-flexbox default: take the parent's
    // full cross. Row of 6 cols × 4 rows, two fills, both must
    // paint all 4 rows.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![expanded(fill("a", None), 1), expanded(fill("b", None), 1)],
    };
    let buf = paint_root(desc, 6, 4);
    for row in 0..4 {
        assert_eq!(cell_at(&buf, row, 0), "a", "row {row} col 0");
        assert_eq!(cell_at(&buf, row, 5), "b", "row {row} col 5");
    }
}

#[test]
fn row_with_no_greedy_children_unchanged_from_phase_2_behavior() {
    // Regression guard: a row of plain text widgets must still
    // collapse to the height of the tallest child, not the parent's
    // max cross. This is the pre-cross-stretch behavior — the new
    // pass 3 is a no-op when no child is cross-greedy.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![text("a"), text("bb"), text("ccc")],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(20, 10));
    // Sum of widths is 6; cross is 1 (all text is 1-tall). Loose
    // bounds → row reports its content size, not the parent's max.
    assert_eq!(
        s,
        Size {
            width: 6,
            height: 1
        }
    );
}

#[test]
fn column_with_expanded_grows_vertically() {
    // Column of 10 rows: text(1 row) + expanded(text "") → expanded = 9.
    let desc = WidgetDescription::Column {
        gap: 0,
        key: None,
        selectable: false,
        children: vec![text("hi"), expanded(text(""), 1)],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(20, 10));
    assert_eq!(root.layout.flex_main_sizes, vec![1, 9]);
}

#[test]
fn flex_with_zero_remaining_collapses() {
    // Non-flex children eat all available main; expanded gets 0.
    let desc = WidgetDescription::Row {
        gap: 0,
        key: None,
        children: vec![text("xxxxx"), expanded(text(""), 1)],
    };
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(5, 1));
    assert_eq!(root.layout.flex_main_sizes, vec![5, 0]);
}

fn constrained(
    child: WidgetDescription,
    min_w: Option<u16>,
    max_w: Option<u16>,
    min_h: Option<u16>,
    max_h: Option<u16>,
) -> WidgetDescription {
    WidgetDescription::Constrained {
        min_width: min_w,
        max_width: max_w,
        min_height: min_h,
        max_height: max_h,
        child: Box::new(child),
        key: None,
    }
}

fn align(child: WidgetDescription, alignment: Alignment) -> WidgetDescription {
    WidgetDescription::Align {
        alignment,
        child: Box::new(child),
        key: None,
    }
}

#[test]
fn constrained_tightens_max_width() {
    // text "hello world" inside constrained max_width=4 → wraps at 4.
    let desc = constrained(text("hello world"), None, Some(4), None, None);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(40, 5));
    assert!(s.width <= 4, "width {s:?} must be ≤ 4");
    assert!(s.height >= 3, "wrapped to multiple lines");
}

#[test]
fn constrained_min_pads_to_minimum() {
    // text "x" with min_width=10 → child renders at 10 wide.
    let desc = constrained(text("x"), Some(10), None, None, None);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(40, 5));
    assert_eq!(s.width, 10);
}

#[test]
fn constrained_intersects_with_parent_max() {
    // requested max_width=20 but parent only allows 5 → 5 wins.
    let desc = constrained(text("hello world"), None, Some(20), None, None);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(5, 5));
    assert!(s.width <= 5);
}

#[test]
fn align_center_positions_text_in_middle() {
    // 11×3 buffer, align center, text "hi" (2 cols × 1 row).
    // h_extra = 9, /2 = 4 → "hi" lands at col 4.
    // v_extra = 2, /2 = 1 → at row 1.
    let desc = align(text("hi"), Alignment::Center);
    let buf = paint_root(desc, 11, 3);
    assert_eq!(cell_at(&buf, 1, 4), "h");
    assert_eq!(cell_at(&buf, 1, 5), "i");
    assert_eq!(cell_at(&buf, 0, 0), " ", "top-left blank");
    assert_eq!(cell_at(&buf, 2, 10), " ", "bottom-right blank");
}

#[test]
fn align_top_left_paints_at_origin() {
    let desc = align(text("AB"), Alignment::TopLeft);
    let buf = paint_root(desc, 10, 3);
    assert_eq!(cell_at(&buf, 0, 0), "A");
    assert_eq!(cell_at(&buf, 0, 1), "B");
}

#[test]
fn align_bottom_right_paints_at_far_corner() {
    let desc = align(text("XY"), Alignment::BottomRight);
    let buf = paint_root(desc, 10, 3);
    // h_extra = 8, v_extra = 2 → starts at (2, 8)
    assert_eq!(cell_at(&buf, 2, 8), "X");
    assert_eq!(cell_at(&buf, 2, 9), "Y");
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

fn anchored(
    child: WidgetDescription,
    anchor: Anchor,
    width: Dimension,
    height: Dimension,
    offset_x: i16,
    offset_y: i16,
) -> WidgetDescription {
    WidgetDescription::Anchored {
        anchor,
        offset_x,
        offset_y,
        width,
        height,
        child: Box::new(child),
        key: None,
    }
}

#[test]
fn anchor_position_for_each_anchor_with_small_child() {
    // Parent 12×6, child 2×2.
    let cases = [
        (Anchor::TopLeft, (0, 0)),
        (Anchor::Top, (0, 5)),
        (Anchor::TopRight, (0, 10)),
        (Anchor::Left, (2, 0)),
        (Anchor::Center, (2, 5)),
        (Anchor::Right, (2, 10)),
        (Anchor::BottomLeft, (4, 0)),
        (Anchor::Bottom, (4, 5)),
        (Anchor::BottomRight, (4, 10)),
    ];
    for (a, (row, col)) in cases {
        assert_eq!(
            anchor_position(a, 12, 6, 2, 2, 0, 0),
            (row, col),
            "anchor {a:?} mispositions"
        );
    }
}

#[test]
fn anchored_center_paints_at_middle() {
    // 12×4 frame, child "AB" (2×1) → center at row 1, col (12-2)/2 = 5.
    let desc = anchored(
        text("AB"),
        Anchor::Center,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        0,
        0,
    );
    let buf = paint_root(desc, 12, 4);
    assert_eq!(cell_at(&buf, 1, 5), "A");
    assert_eq!(cell_at(&buf, 1, 6), "B");
    // Surrounding cells are blank — anchored doesn't paint outside the
    // child rect, leaving the parent framebuffer untouched.
    assert_eq!(cell_at(&buf, 0, 0), " ");
    assert_eq!(cell_at(&buf, 3, 11), " ");
}

#[test]
fn anchored_top_left_paints_at_origin() {
    let desc = anchored(
        text("XY"),
        Anchor::TopLeft,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        0,
        0,
    );
    let buf = paint_root(desc, 8, 3);
    assert_eq!(cell_at(&buf, 0, 0), "X");
    assert_eq!(cell_at(&buf, 0, 1), "Y");
}

#[test]
fn anchored_bottom_right_paints_at_far_corner() {
    let desc = anchored(
        text("MN"),
        Anchor::BottomRight,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        0,
        0,
    );
    let buf = paint_root(desc, 10, 4);
    // h_extra = 10-2 = 8, v_extra = 4-1 = 3 → starts at (3, 8)
    assert_eq!(cell_at(&buf, 3, 8), "M");
    assert_eq!(cell_at(&buf, 3, 9), "N");
}

#[test]
fn anchored_percent_width_resolves_against_parent() {
    // 20-col parent, width = "50%" → child measured at 10 cols.
    let desc = anchored(
        text("hello world"),
        Anchor::TopLeft,
        Dimension::Percent(50),
        Dimension::Intrinsic,
        0,
        0,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(20, 5));
    let cs = root.layout.anchored_child_size.expect("anchored size");
    assert_eq!(cs.width, 10);
}

#[test]
fn anchored_offset_shifts_position() {
    // Center of a 10×4 with child 2×1 = (1, 4); +offset (1, 1) = (2, 5).
    let desc = anchored(
        text("AB"),
        Anchor::Center,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        1,
        1,
    );
    let buf = paint_root(desc, 10, 4);
    assert_eq!(cell_at(&buf, 2, 5), "A");
    assert_eq!(cell_at(&buf, 2, 6), "B");
}

#[test]
fn anchored_negative_offset_shifts_toward_origin() {
    // Center → (1, 4); -1, -1 → (0, 3).
    let desc = anchored(
        text("AB"),
        Anchor::Center,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        -1,
        -1,
    );
    let buf = paint_root(desc, 10, 4);
    assert_eq!(cell_at(&buf, 0, 3), "A");
    assert_eq!(cell_at(&buf, 0, 4), "B");
}

#[test]
fn anchored_negative_offset_saturates_at_zero() {
    // Top-left + negative offset clamps at origin (no underflow).
    let desc = anchored(
        text("AB"),
        Anchor::TopLeft,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        -10,
        -10,
    );
    let buf = paint_root(desc, 8, 3);
    assert_eq!(cell_at(&buf, 0, 0), "A");
    assert_eq!(cell_at(&buf, 0, 1), "B");
}

#[test]
fn anchored_fixed_width_clamps_to_parent() {
    // Requested width 100 in a 10-col parent → clamped to 10.
    let desc = anchored(
        text("hi"),
        Anchor::TopLeft,
        Dimension::Cells(100),
        Dimension::Intrinsic,
        0,
        0,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(10, 3));
    let cs = root.layout.anchored_child_size.expect("anchored size");
    assert_eq!(cs.width, 10);
}

#[test]
fn anchored_size_fills_parent() {
    // Anchored claims the full parent rect regardless of child size.
    let desc = anchored(
        text("a"),
        Anchor::Center,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        0,
        0,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let s = layout(root, Constraints::loose(20, 5));
    assert_eq!(
        s,
        Size {
            width: 20,
            height: 5
        }
    );
}

#[test]
fn anchored_child_larger_than_parent_clips_at_anchor_side() {
    // Child 6×3 inside a 4×2 parent, anchored bottom-right.
    // Resolved child size clamps to parent (4×2); anchor offsets clamp to 0.
    let desc = anchored(
        text("ABCDEF"),
        Anchor::BottomRight,
        Dimension::Intrinsic,
        Dimension::Intrinsic,
        0,
        0,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let root = rec.root.as_mut().unwrap();
    let _ = layout(root, Constraints::loose(4, 2));
    let cs = root.layout.anchored_child_size.expect("anchored size");
    // child measured 6×1 inside loose bounds (text wraps to width 4 →
    // multiple rows). Either way, clamped to parent width.
    assert!(cs.width <= 4);
    assert!(cs.height <= 2);
}

#[test]
fn anchored_inside_stack_overlays_centered() {
    // stack { text("background"), anchored center { text("X") } }
    // 11×3 → "X" lands at (1, 5).
    let desc = WidgetDescription::Stack {
        key: None,
        children: vec![
            text("aaaaaaaaaaa"),
            anchored(
                text("X"),
                Anchor::Center,
                Dimension::Intrinsic,
                Dimension::Intrinsic,
                0,
                0,
            ),
        ],
    };
    let buf = paint_root(desc, 11, 3);
    assert_eq!(cell_at(&buf, 1, 5), "X", "popup centered over background");
    assert_eq!(cell_at(&buf, 0, 0), "a", "background preserved at top-left");
    assert_eq!(
        cell_at(&buf, 0, 10),
        "a",
        "background preserved at top-right"
    );
}

/// Stacking a styled `tui.text` over a wider painted background must
/// occlude the cells the overlay's rect covers — not just the cells
/// the overlay's glyphs touch. This is the toast-popup pattern: a
/// short label inside a fixed-width anchored rect should hide
/// whatever was painted underneath, both within the glyph run and
/// the trailing blank columns of its rect.
#[test]
fn styled_text_occludes_full_rect_in_stack_overlay() {
    use crate::desc::Color;

    let bg = Color::Rgb(0x2a, 0x33, 0x40);
    let fg = Color::Rgb(0x88, 0xcc, 0xff);
    let toast_style = Style {
        fg: Some(fg),
        bg: Some(bg),
        ..Style::default()
    };

    // Background: 12 'X' chars across one row.
    // Overlay: anchored top-left, 8 cells wide, with text "hi"
    // (2 chars). Cells 2..8 within the overlay rect are trailing
    // blanks the leaf must paint with the toast bg.
    let overlay = WidgetDescription::Anchored {
        anchor: Anchor::TopLeft,
        offset_x: 0,
        offset_y: 0,
        width: Dimension::Cells(8),
        height: Dimension::Cells(1),
        child: Box::new(WidgetDescription::Text {
            content: "hi".into(),
            style: Some(toast_style),
            wrap: WrapMode::None,
            key: None,
        }),
        key: None,
    };
    let desc = WidgetDescription::Stack {
        key: None,
        children: vec![text("XXXXXXXXXXXX"), overlay],
    };
    let buf = paint_root(desc, 12, 1);

    // The text glyphs land in cols 0-1.
    assert_eq!(cell_at(&buf, 0, 0), "h");
    assert_eq!(cell_at(&buf, 0, 1), "i");
    // Cols 2..8 are the trailing blanks of the overlay rect — they
    // must carry the toast style (bg occludes), and the underlying
    // 'X' chars must be gone.
    for (col, cell) in buf.lines[0].cells.iter().enumerate().take(8).skip(2) {
        assert_eq!(
            cell.text, " ",
            "col {col} should be a blank, not bg-text leak"
        );
        assert_eq!(
            cell.style.bg,
            Some(bg),
            "col {col} must inherit toast bg so the overlay occludes underneath"
        );
    }
    // Cols 8..12 are outside the overlay rect — the background
    // 'XXXX' is preserved (the overlay only owns its own rect).
    for col in 8..12 {
        assert_eq!(
            cell_at(&buf, 0, col),
            "X",
            "col {col} (outside overlay rect) keeps background"
        );
    }
}

// ── Spans ────────────────────────────────────────────────────────

fn span(text: &str, style: Style) -> Span {
    Span {
        text: text.to_string(),
        style,
    }
}

fn spans_desc(spans: Vec<Span>, wrap: WrapMode) -> WidgetDescription {
    WidgetDescription::Spans {
        spans,
        wrap,
        key: None,
    }
}

#[test]
fn spans_layout_concatenates_widths() {
    let s = vec![
        span("hello ", Style::default()),
        span(
            "world",
            Style {
                bold: true,
                ..Style::default()
            },
        ),
    ];
    let desc = spans_desc(s, WrapMode::Word);
    let buf = paint_root(desc, 20, 1);
    assert_eq!(cell_at(&buf, 0, 0), "h");
    assert_eq!(cell_at(&buf, 0, 6), "w");
    assert_eq!(cell_at(&buf, 0, 10), "d");
}

#[test]
fn spans_per_segment_styles_land_on_cells() {
    use crate::desc::Color;
    let red = Style {
        fg: Some(Color::Rgb(255, 0, 0)),
        ..Style::default()
    };
    let bold = Style {
        bold: true,
        ..Style::default()
    };
    let s = vec![span("ab", red), span("cd", bold)];
    let desc = spans_desc(s, WrapMode::None);
    let buf = paint_root(desc, 10, 1);
    assert_eq!(buf.lines[0].cells[0].style, red);
    assert_eq!(buf.lines[0].cells[1].style, red);
    assert_eq!(buf.lines[0].cells[2].style, bold);
    assert_eq!(buf.lines[0].cells[3].style, bold);
}

#[test]
fn spans_wrap_word_splits_across_span_boundary() {
    // Span boundary in the middle of a word should NOT force a break
    // — wrapping operates on the concatenated logical text.
    let s = vec![
        span("hello", Style::default()),
        span(
            " world",
            Style {
                bold: true,
                ..Style::default()
            },
        ),
    ];
    let desc = spans_desc(s, WrapMode::Word);
    let buf = paint_root(desc, 6, 2);
    // First row: "hello " (6 cells), second row: "world".
    assert_eq!(cell_at(&buf, 0, 0), "h");
    assert_eq!(cell_at(&buf, 0, 4), "o");
    assert_eq!(cell_at(&buf, 1, 0), "w");
    assert_eq!(cell_at(&buf, 1, 4), "d");
}

#[test]
fn spans_wrap_char_treats_styled_chars_uniformly() {
    let s = vec![
        span("abcd", Style::default()),
        span("efgh", Style::default()),
    ];
    let desc = spans_desc(s, WrapMode::Char);
    let buf = paint_root(desc, 3, 3);
    assert_eq!(cell_at(&buf, 0, 0), "a");
    assert_eq!(cell_at(&buf, 0, 2), "c");
    assert_eq!(cell_at(&buf, 1, 0), "d");
    assert_eq!(cell_at(&buf, 1, 2), "f");
    assert_eq!(cell_at(&buf, 2, 0), "g");
    assert_eq!(cell_at(&buf, 2, 1), "h");
}

#[test]
fn spans_wrap_none_truncates_to_width() {
    let s = vec![span("abcdefghij", Style::default())];
    let desc = spans_desc(s, WrapMode::None);
    let buf = paint_root(desc, 4, 1);
    assert_eq!(cell_at(&buf, 0, 0), "a");
    assert_eq!(cell_at(&buf, 0, 3), "d");
}

#[test]
fn spans_explicit_newline_breaks_line() {
    let s = vec![span("a\nb", Style::default())];
    let desc = spans_desc(s, WrapMode::Word);
    let buf = paint_root(desc, 10, 2);
    assert_eq!(cell_at(&buf, 0, 0), "a");
    assert_eq!(cell_at(&buf, 1, 0), "b");
}

// ── Markdown ─────────────────────────────────────────────────────

fn markdown_desc(source: &str, theme: Option<MarkdownTheme>) -> WidgetDescription {
    WidgetDescription::Markdown {
        source: source.into(),
        theme,
        wrap: WrapMode::Word,
        key: None,
    }
}

#[test]
fn markdown_renders_paragraph_through_engine() {
    let desc = markdown_desc("hello", None);
    let buf = paint_root(desc, 20, 2);
    assert_eq!(cell_at(&buf, 0, 0), "h");
    assert_eq!(cell_at(&buf, 0, 4), "o");
}

#[test]
fn markdown_with_theme_paints_styled_chars() {
    use crate::desc::Color;
    let h1 = Style {
        bold: true,
        fg: Some(Color::Rgb(0xff, 0, 0)),
        ..Style::default()
    };
    let theme = MarkdownTheme {
        h1: Some(crate::desc::HeadingStyle {
            style: h1,
            prefix: None,
        }),
        ..MarkdownTheme::default()
    };
    let desc = markdown_desc("# Title", Some(theme));
    let buf = paint_root(desc, 20, 2);
    let cell_t = &buf.lines[0].cells[0];
    assert_eq!(cell_t.text, "T");
    assert_eq!(cell_t.style, h1);
}

#[test]
fn markdown_neutral_theme_keeps_default_style() {
    let desc = markdown_desc("**bold**", None);
    let buf = paint_root(desc, 20, 2);
    let b = &buf.lines[0].cells[0];
    assert_eq!(b.text, "b");
    assert_eq!(b.style, Style::default());
}

// ── Scrollable tests ────────────────────────────────────────────────

fn scrollable(child: WidgetDescription, key: &str) -> WidgetDescription {
    WidgetDescription::Scrollable {
        key: Some(key.into()),
        child: Box::new(child),
        stick_to: None,
        on_scroll: None,
        scrollbar: ScrollbarMode::Auto,
        style: None,
        selectable: false,
    }
}

fn scrollable_with(
    child: WidgetDescription,
    key: &str,
    stick_to: Option<StickTo>,
    scrollbar: ScrollbarMode,
) -> WidgetDescription {
    WidgetDescription::Scrollable {
        key: Some(key.into()),
        child: Box::new(child),
        stick_to,
        on_scroll: None,
        scrollbar,
        style: None,
        selectable: false,
    }
}

fn column(children: Vec<WidgetDescription>, gap: u16) -> WidgetDescription {
    WidgetDescription::Column {
        children,
        gap,
        key: None,
        selectable: false,
    }
}

fn long_column(n: u16) -> WidgetDescription {
    let kids: Vec<_> = (0..n).map(|i| text(&format!("line-{i}"))).collect();
    column(kids, 0)
}

fn scrollable_state(rec: &Reconciler) -> ScrollableState {
    let root = rec.root.as_ref().expect("root");
    match &root.state {
        InstanceState::Scrollable(s) => s.clone(),
        _ => panic!("expected scrollable root"),
    }
}

#[test]
fn scrollable_layout_stores_content_and_viewport_heights() {
    // 12 rows of content into a 5-row viewport.
    let mut rec = Reconciler::new();
    rec.reconcile(scrollable(long_column(12), "transcript"));
    let mut buf = FrameBuffer::new(20, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 20, 5, &mut buf);
    let st = scrollable_state(&rec);
    assert_eq!(st.content_height, 12);
    assert_eq!(st.viewport_height, 5);
    assert_eq!(st.scroll_y_max(), 7);
}

#[test]
fn scrollable_no_overflow_does_not_show_scrollbar() {
    // 3 rows of content into a 5-row viewport — no bar in `auto`.
    let desc = scrollable_with(long_column(3), "k", None, ScrollbarMode::Auto);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // Last column should be blank (no track painted).
    for r in 0..5 {
        assert_eq!(cell_at(&buf, r, 9), " ", "row {r} last col is blank");
    }
}

#[test]
fn scrollable_overflow_paints_track_and_thumb() {
    let desc = scrollable_with(long_column(20), "k", None, ScrollbarMode::Auto);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // Last column at row 0 is the thumb (since scroll_y = 0). The
    // remaining rows show the track glyph.
    let bar_col = 9;
    let r0 = cell_at(&buf, 0, bar_col);
    assert_eq!(r0, "█", "thumb at top of track");
    // Some row below has a track glyph.
    let mut found_track = false;
    for r in 1..5 {
        if cell_at(&buf, r, bar_col) == "│" {
            found_track = true;
            break;
        }
    }
    assert!(found_track, "track glyph should appear below thumb");
}

#[test]
fn scrollbar_thumb_lands_at_exact_top_middle_and_bottom() {
    let desc = scrollable_with(long_column(20), "k", None, ScrollbarMode::Auto);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let bar_col = 9;

    for (offset, expected_top) in [(0, 0), (7, 1), (15, 4)] {
        if let Some(root) = rec.root.as_mut() {
            if let InstanceState::Scrollable(s) = &mut root.state {
                s.scroll_y = offset;
                s.was_at_start = offset == 0;
                s.was_at_end = offset == 15;
            }
        }
        let mut buf = FrameBuffer::new(10, 5);
        layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
        let thumb_rows: Vec<_> = (0..5)
            .filter(|row| cell_at(&buf, *row, bar_col) == "█")
            .collect();
        assert_eq!(thumb_rows, vec![expected_top], "offset {offset}");
    }
}

#[test]
fn scrollable_resize_fit_clamps_hides_bar_then_restores_overflow() {
    let desc = scrollable_with(long_column(8), "k", None, ScrollbarMode::Auto);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut small = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut small);
    if let Some(root) = rec.root.as_mut() {
        if let InstanceState::Scrollable(s) = &mut root.state {
            s.scroll_y = 3;
        }
    }

    let mut large = FrameBuffer::new(10, 10);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 10, &mut large);
    assert_eq!(scrollable_state(&rec).scroll_y, 0);
    assert!((0..10).all(|row| cell_at(&large, row, 9) == " "));

    let mut small_again = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut small_again);
    assert_eq!(scrollable_state(&rec).scroll_y_max(), 3);
    assert!((0..5).any(|row| cell_at(&small_again, row, 9) == "█"));
}

#[test]
fn scrollable_always_mode_paints_bar_even_without_overflow() {
    let desc = scrollable_with(long_column(2), "k", None, ScrollbarMode::Always);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // Track must be present; with content_h <= viewport_h the
    // thumb fills the gutter (max == 0, scroll_room == 0, thumb_h
    // == viewport_h).
    for r in 0..5 {
        let g = cell_at(&buf, r, 9);
        assert!(g == "█" || g == "│", "row {r} gutter glyph = {g:?}");
    }
}

#[test]
fn scrollable_never_mode_suppresses_bar_even_with_overflow() {
    let desc = scrollable_with(long_column(20), "k", None, ScrollbarMode::Never);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // No bar painted on the last column.
    for r in 0..5 {
        let g = cell_at(&buf, r, 9);
        assert_ne!(g, "█", "row {r} should not show thumb");
        assert_ne!(g, "│", "row {r} should not show track");
    }
}

#[test]
fn scrollable_clamps_scroll_y_after_layout_when_content_shrinks() {
    // Start with overflow: scroll_y = 5.
    let mut rec = Reconciler::new();
    rec.reconcile(scrollable(long_column(20), "k"));
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // Move the offset partway down.
    if let Some(root) = rec.root.as_mut() {
        if let InstanceState::Scrollable(s) = &mut root.state {
            s.scroll_y = 12;
            s.was_at_end = false;
            s.was_at_start = false;
        }
    }
    // Now shrink content to 4 rows — scroll_y should clamp to 0.
    rec.reconcile(scrollable(long_column(4), "k"));
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    let st = scrollable_state(&rec);
    assert_eq!(st.scroll_y, 0, "scroll_y must clamp after content shrinks");
}

#[test]
fn stick_to_end_pins_to_bottom_on_first_paint() {
    // 20 rows of content, viewport = 5. With stick_to = end, scroll_y
    // should land at scroll_y_max (15) without any user input.
    let desc = scrollable_with(
        long_column(20),
        "k",
        Some(StickTo::End),
        ScrollbarMode::Auto,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    let st = scrollable_state(&rec);
    assert_eq!(st.scroll_y, 15);
    assert!(st.was_at_end);
}

#[test]
fn stick_to_end_follows_growing_content_when_at_bottom() {
    let desc = scrollable_with(
        long_column(10),
        "k",
        Some(StickTo::End),
        ScrollbarMode::Auto,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    let st0 = scrollable_state(&rec);
    assert_eq!(st0.scroll_y, 5, "first paint pins at bottom");

    // Content grows to 30 rows; user has not moved.
    let desc2 = scrollable_with(
        long_column(30),
        "k",
        Some(StickTo::End),
        ScrollbarMode::Auto,
    );
    rec.reconcile(desc2);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    let st1 = scrollable_state(&rec);
    assert_eq!(st1.scroll_y, 25, "follows the new bottom");
}

#[test]
fn stick_to_end_does_not_drag_user_who_scrolled_away_from_bottom() {
    let desc = scrollable_with(
        long_column(20),
        "k",
        Some(StickTo::End),
        ScrollbarMode::Auto,
    );
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    // User scrolled up away from the bottom.
    if let Some(root) = rec.root.as_mut() {
        if let InstanceState::Scrollable(s) = &mut root.state {
            s.scroll_y = 5;
            s.was_at_end = false;
        }
    }
    // Content grows; scroll_y should stay where it was, not jump back.
    let desc2 = scrollable_with(
        long_column(30),
        "k",
        Some(StickTo::End),
        ScrollbarMode::Auto,
    );
    rec.reconcile(desc2);
    let mut buf = FrameBuffer::new(10, 5);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 5, &mut buf);
    let st = scrollable_state(&rec);
    assert_eq!(st.scroll_y, 5, "user position preserved");
    assert!(!st.was_at_end);
}

/// Bug 4 (wide chars) regression: a CJK / fullwidth / emoji glyph is
/// width-2 per `unicode-width`. Each such char should occupy
/// **exactly two cells** — one for the glyph, one blank for the
/// spillover — so total horizontal advance equals the glyph's
/// display width and `string_width` is honoured. The earlier shape
/// did `col += w` for the glyph cell AND advanced once more per
/// blank, double-counting the spillover and shifting every char
/// after a wide char one extra cell to the right per occurrence
/// (visible as e.g. `你 好 世 界` rendering with double-spaced
/// glyphs and trailing chars wrapping early).
#[test]
fn wide_char_writes_one_glyph_plus_one_blank_no_double_advance() {
    // `你好` is two East-Asian Wide chars (width 2 each = 4 cells
    // total). After the run, an ASCII `x` should land at col 4.
    let buf = paint_root(text("你好x"), 8, 1);
    assert_eq!(cell_at(&buf, 0, 0), "你", "glyph at col 0");
    assert_eq!(cell_at(&buf, 0, 1), " ", "spillover blank for `你`");
    assert_eq!(cell_at(&buf, 0, 2), "好", "next glyph at col 2");
    assert_eq!(cell_at(&buf, 0, 3), " ", "spillover blank for `好`");
    assert_eq!(
        cell_at(&buf, 0, 4),
        "x",
        "ASCII follows immediately, no extra gap"
    );
}

/// Same contract for the styled-rows path (markdown, spans). The
/// Lua composition uses both `tui.text` (plain) and `tui.markdown`
/// (styled) for transcript prose, so both writers need the
/// invariant pinned.
#[test]
fn wide_char_writes_through_styled_painter_without_double_advance() {
    // Drive paint_styled_rows directly via the spans primitive so
    // we exercise write_styled_row, not write_run. `Spans` painter
    // delegates to paint_styled_rows.
    let desc = WidgetDescription::Spans {
        spans: vec![Span {
            text: "你好x".into(),
            style: Style::default(),
        }],
        wrap: WrapMode::None,
        key: None,
    };
    let buf = paint_root(desc, 8, 1);
    assert_eq!(cell_at(&buf, 0, 0), "你");
    assert_eq!(cell_at(&buf, 0, 1), " ", "spillover blank for `你`");
    assert_eq!(cell_at(&buf, 0, 2), "好");
    assert_eq!(cell_at(&buf, 0, 3), " ", "spillover blank for `好`");
    assert_eq!(
        cell_at(&buf, 0, 4),
        "x",
        "ASCII follows at col 4 with no extra cell gap"
    );
}

#[test]
fn scrollable_paints_window_at_scroll_y() {
    // 20 rows: "line-0" .. "line-19". Viewport = 3. Scroll to row 5.
    let desc = scrollable_with(long_column(20), "k", None, ScrollbarMode::Never);
    let mut rec = Reconciler::new();
    rec.reconcile(desc);
    let mut buf = FrameBuffer::new(10, 3);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 3, &mut buf);
    // First paint at scroll_y = 0.
    assert_eq!(cell_at(&buf, 0, 0), "l", "top of content shows line-0");

    if let Some(root) = rec.root.as_mut() {
        if let InstanceState::Scrollable(s) = &mut root.state {
            s.scroll_y = 5;
        }
    }
    let mut buf = FrameBuffer::new(10, 3);
    layout_and_paint(rec.root.as_mut().unwrap(), 10, 3, &mut buf);
    // Row 0 should now show line-5 ("line-5").
    let row0: String = buf.lines[0].cells.iter().map(|c| c.text.clone()).collect();
    assert!(
        row0.starts_with("line-5"),
        "expected line-5 at row 0, got {row0:?}"
    );
}
