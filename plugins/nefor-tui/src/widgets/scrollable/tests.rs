use super::*;

#[test]
fn scroll_y_max_zero_when_content_fits() {
    let s = ScrollableState {
        content_height: 10,
        viewport_height: 20,
        ..Default::default()
    };
    assert_eq!(s.scroll_y_max(), 0);
}

#[test]
fn scroll_y_max_positive_when_content_overflows() {
    let s = ScrollableState {
        content_height: 100,
        viewport_height: 20,
        ..Default::default()
    };
    assert_eq!(s.scroll_y_max(), 80);
}

#[test]
fn scroll_by_signed_clamps_to_max() {
    let mut s = ScrollableState {
        scroll_y: 0,
        content_height: 50,
        viewport_height: 10,
        ..Default::default()
    };
    scroll_by_signed(&mut s, 100);
    assert_eq!(s.scroll_y, 40);
}

#[test]
fn scroll_by_signed_clamps_to_zero() {
    let mut s = ScrollableState {
        scroll_y: 5,
        content_height: 50,
        viewport_height: 10,
        ..Default::default()
    };
    scroll_by_signed(&mut s, -100);
    assert_eq!(s.scroll_y, 0);
}

#[test]
fn scroll_by_signed_zero_max_is_pinned_at_zero() {
    let mut s = ScrollableState {
        scroll_y: 0,
        content_height: 5,
        viewport_height: 10,
        ..Default::default()
    };
    scroll_by_signed(&mut s, 100);
    assert_eq!(s.scroll_y, 0);
}

#[test]
fn scroll_by_signed_clears_was_at_end_when_user_scrolls_up() {
    // Bug-fix coverage: wheel-up from the bottom must drop the
    // `was_at_end` flag so `paint_scrollable` doesn't re-pin to
    // bottom under `stick_to = end`. Pre-fix this flag stayed sticky
    // and the transcript appeared "not scrollable".
    let mut s = ScrollableState {
        scroll_y: 40,
        content_height: 50,
        viewport_height: 10,
        was_at_end: true,
        was_at_start: false,
        seeded: true,
        ..Default::default()
    };
    scroll_by_signed(&mut s, -3);
    assert_eq!(s.scroll_y, 37);
    assert!(
        !s.was_at_end,
        "scrolling up off the bottom must clear was_at_end"
    );
    assert!(!s.was_at_start);
}

#[test]
fn scroll_by_signed_sets_was_at_start_when_user_hits_top() {
    let mut s = ScrollableState {
        scroll_y: 2,
        content_height: 50,
        viewport_height: 10,
        was_at_end: false,
        was_at_start: false,
        seeded: true,
        ..Default::default()
    };
    scroll_by_signed(&mut s, -100);
    assert_eq!(s.scroll_y, 0);
    assert!(s.was_at_start, "landing at top must set was_at_start");
}

#[test]
fn scroll_by_signed_sets_was_at_end_when_user_scrolls_to_bottom() {
    let mut s = ScrollableState {
        scroll_y: 5,
        content_height: 50,
        viewport_height: 10,
        was_at_end: false,
        was_at_start: false,
        seeded: true,
        ..Default::default()
    };
    scroll_by_signed(&mut s, 100);
    assert_eq!(s.scroll_y, 40);
    assert!(s.was_at_end, "landing at bottom must set was_at_end");
}

#[test]
fn reveal_range_moves_only_when_target_is_outside_viewport() {
    let mut s = ScrollableState {
        scroll_y: 10,
        content_height: 50,
        viewport_height: 8,
        ..Default::default()
    };
    reveal_range(&mut s, 12, 13);
    assert_eq!(s.scroll_y, 10, "visible middle row must not move");
    reveal_range(&mut s, 4, 5);
    assert_eq!(s.scroll_y, 4, "row above viewport aligns to top");
    reveal_range(&mut s, 20, 21);
    assert_eq!(s.scroll_y, 13, "row below viewport aligns to bottom");
}

#[test]
fn reveal_range_clamps_after_resize_and_for_short_content() {
    let mut s = ScrollableState {
        scroll_y: 30,
        content_height: 40,
        viewport_height: 15,
        ..Default::default()
    };
    reveal_range(&mut s, 39, 40);
    assert_eq!(s.scroll_y, 25, "reveal clamps to resized maximum");

    s.content_height = 5;
    s.viewport_height = 10;
    reveal_range(&mut s, 4, 5);
    assert_eq!(s.scroll_y, 0, "short content has no scroll offset");
    assert!(s.was_at_start && s.was_at_end);
}
