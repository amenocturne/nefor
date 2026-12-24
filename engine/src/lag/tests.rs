use super::*;

#[test]
fn a_program_is_reported_behind_now_and_then_and_caught_up_once() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut lag = Lag::default();
    let behind = |seconds| Some(Report::Behind(Duration::from_secs(seconds)));

    assert_eq!(lag.check(at(0), None), None);
    assert_eq!(lag.check(at(1), Some(at(0))), None, "not yet long");
    assert_eq!(lag.check(at(3), Some(at(0))), behind(3));
    assert_eq!(lag.check(at(4), Some(at(0))), None, "said a second ago");
    assert_eq!(lag.check(at(13), Some(at(5))), behind(8), "a later line");
    assert_eq!(
        lag.check(at(14), None),
        Some(Report::CaughtUp(Duration::from_secs(14)))
    );
    assert_eq!(lag.check(at(15), None), None);
    assert_eq!(
        lag.check(at(16), Some(at(15))),
        None,
        "a new lag starts over"
    );
}
