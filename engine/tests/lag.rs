use nefor::bus::lag::{LagStep, LagWatch, REPORT_EVERY};
use std::time::{Duration, Instant};

#[test]
fn reports_past_the_threshold_repeats_and_clears() {
    let start = Instant::now();
    let mut watch = LagWatch::default();
    assert_eq!(watch.observe(start, None), LagStep::Quiet);
    assert_eq!(
        watch.observe(start, Some(Duration::from_millis(500))),
        LagStep::Quiet
    );
    let first = start + Duration::from_secs(3);
    assert_eq!(
        watch.observe(first, Some(Duration::from_secs(3))),
        LagStep::Behind {
            oldest: Duration::from_secs(3)
        }
    );
    assert_eq!(
        watch.observe(first + Duration::from_secs(1), Some(Duration::from_secs(4))),
        LagStep::Quiet
    );
    let again = first + REPORT_EVERY;
    assert_eq!(
        watch.observe(again, Some(Duration::from_secs(13))),
        LagStep::Behind {
            oldest: Duration::from_secs(13)
        }
    );
    assert_eq!(
        watch.observe(again + Duration::from_secs(1), None),
        LagStep::CaughtUp {
            after: Duration::from_secs(14)
        }
    );
    assert_eq!(watch.observe(again, None), LagStep::Quiet);
}
