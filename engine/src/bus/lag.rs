//! When a process falls behind reading what the engine writes to it, the
//! engine reports it. It never drops a frame or ends the process because of
//! it: the queues toward a process have no cap, and running out of memory is
//! the acceptable failure, losing a message is not.
//!
//! The writer measures the lag as the age of the oldest frame it holds for
//! the process and feeds it to a [`LagWatch`], which decides when a report
//! is due. These constants decide only when a log line is written.
use std::time::{Duration, Instant};

/// The oldest waiting frame must be this old before the lag is reported.
pub const REPORT_AFTER: Duration = Duration::from_secs(2);
/// A lag that continues is reported again at this interval.
pub const REPORT_EVERY: Duration = Duration::from_secs(10);

/// What the caller logs after one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LagStep {
    /// Nothing to log.
    Quiet,
    /// Still behind: log how far and for how long.
    Behind {
        /// How long ago the oldest waiting frame was queued.
        oldest: Duration,
    },
    /// A reported lag has cleared after this long.
    CaughtUp {
        /// From the first reported frame's queueing to now.
        after: Duration,
    },
}

/// Report cadence for one queue. Observe it periodically.
#[derive(Debug, Default)]
pub struct LagWatch {
    /// When the lag that is being reported began, and when to report again.
    reporting: Option<(Instant, Instant)>,
}

impl LagWatch {
    /// `oldest` is the age of the oldest frame still waiting, or `None`
    /// when nothing waits.
    pub fn observe(&mut self, now: Instant, oldest: Option<Duration>) -> LagStep {
        match (
            oldest.filter(|age| *age >= REPORT_AFTER),
            &mut self.reporting,
        ) {
            (None, None) => LagStep::Quiet,
            (None, Some((began, _))) => {
                let after = now.saturating_duration_since(*began);
                self.reporting = None;
                LagStep::CaughtUp { after }
            }
            (Some(oldest), None) => {
                let began = now.checked_sub(oldest).unwrap_or(now);
                self.reporting = Some((began, now + REPORT_EVERY));
                LagStep::Behind { oldest }
            }
            (Some(oldest), Some((_, next))) if now >= *next => {
                *next = now + REPORT_EVERY;
                LagStep::Behind { oldest }
            }
            (Some(_), Some(_)) => LagStep::Quiet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
