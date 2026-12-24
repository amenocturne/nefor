use super::*;

#[test]
fn forward_advances_through_frames() {
    // 4 frames over 1000ms — 250ms per frame.
    for (now, expected) in [(0, 0), (250, 1), (500, 2), (999, 3)] {
        let s = sample(4, 1000, None, AnimationDirection::Forward, 0, now);
        assert_eq!(s.frame_index, expected, "@ {now}ms");
        assert!(!s.completed);
    }
}

#[test]
fn forward_wraps_indefinitely() {
    // Past one cycle, frame should wrap.
    let s = sample(4, 1000, None, AnimationDirection::Forward, 0, 1250);
    assert_eq!(s.frame_index, 1);
    assert!(!s.completed);
}

#[test]
fn finite_iterations_hold_last_frame() {
    let s = sample(4, 1000, Some(2), AnimationDirection::Forward, 0, 5000);
    assert_eq!(s.frame_index, 3, "should hold final frame");
    assert!(s.completed);
}

#[test]
fn reverse_counts_down() {
    // Frames 0..4. At t=0, reverse should be at the end (or near it).
    let s = sample(4, 1000, None, AnimationDirection::Reverse, 0, 0);
    assert_eq!(s.frame_index, 3, "reverse @ t=0 should pick last frame");
    // Just past 0 — just inside the first leg, dropping toward index 2.
    let s = sample(4, 1000, None, AnimationDirection::Reverse, 0, 250);
    assert_eq!(s.frame_index, 2);
    let s = sample(4, 1000, None, AnimationDirection::Reverse, 0, 750);
    assert_eq!(s.frame_index, 0);
}

#[test]
fn reverse_finite_holds_first_frame() {
    let s = sample(4, 1000, Some(2), AnimationDirection::Reverse, 0, 5000);
    assert_eq!(s.frame_index, 0);
    assert!(s.completed);
}

#[test]
fn alternate_goes_forward_then_back() {
    // 2 frames over 1000ms duration. Alternate:
    // t in [0, 1)  → forward leg → frame 0 then 1
    // t in [1, 2)  → reverse leg → frame 1 then 0
    let s = sample(2, 1000, None, AnimationDirection::Alternate, 0, 0);
    assert_eq!(s.frame_index, 0);
    let s = sample(2, 1000, None, AnimationDirection::Alternate, 0, 600);
    assert_eq!(s.frame_index, 1);
    let s = sample(2, 1000, None, AnimationDirection::Alternate, 0, 1100);
    assert_eq!(s.frame_index, 1);
    let s = sample(2, 1000, None, AnimationDirection::Alternate, 0, 1700);
    assert_eq!(s.frame_index, 0);
}

#[test]
fn high_speed_sampling_drops_intermediate_frames_gracefully() {
    // 1000 frames over 10ms — frame period 0.01ms. Sampling every
    // 1ms must still yield a well-formed in-range index, never
    // panic, and stay strictly inside [0, frames_len).
    for now in 0..1000 {
        let s = sample(1000, 10, None, AnimationDirection::Forward, 0, now);
        assert!(s.frame_index < 1000);
        assert!(!s.completed);
    }
}

#[test]
fn mount_offset_shifts_origin() {
    // Animation that mounted at 500ms should treat now=750 as 250ms
    // elapsed (frame 1 of 4 at 1000ms duration).
    let s = sample(4, 1000, None, AnimationDirection::Forward, 500, 750);
    assert_eq!(s.frame_index, 1);
}

#[test]
fn single_frame_animation_always_zero() {
    let s = sample(1, 1000, None, AnimationDirection::Forward, 0, 9999);
    assert_eq!(s.frame_index, 0);
}
