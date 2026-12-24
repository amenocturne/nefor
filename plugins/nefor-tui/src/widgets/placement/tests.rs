use super::*;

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
