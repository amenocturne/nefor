//! When to say in the engine's log that a program is behind with its input.
//!
//! That is all that happens to a slow program: its queue has no limit, and it
//! loses no line. Running out of memory is a failure we accept, a lost message
//! is not.

use std::time::{Duration, Instant};

/// A line that has waited this long is worth a report.
pub(crate) const REPORT_AFTER: Duration = Duration::from_secs(2);
/// How soon to say it again while it lasts.
pub(crate) const REPORT_EVERY: Duration = Duration::from_secs(10);

/// What to report about one program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    /// The oldest line it has not taken has waited this long.
    Behind(Duration),
    /// It took all that waited. It was behind this long.
    CaughtUp(Duration),
}

#[derive(Debug, Default)]
pub(crate) struct Lag {
    /// Since when it is behind, and when to report that again.
    reported: Option<(Instant, Instant)>,
}

impl Lag {
    /// Give the time since when the oldest line waits, or `None` when none does.
    pub(crate) fn check(&mut self, now: Instant, waiting: Option<Instant>) -> Option<Report> {
        let Some(waiting) = waiting else {
            let (began, _) = self.reported.take()?;
            return Some(Report::CaughtUp(now.saturating_duration_since(began)));
        };
        let waited = now.saturating_duration_since(waiting);
        let due = match self.reported {
            Some((_, again)) => now >= again,
            None => waited >= REPORT_AFTER,
        };
        if !due {
            return None;
        }
        let began = self.reported.map_or(waiting, |(began, _)| began);
        self.reported = Some((began, now + REPORT_EVERY));
        Some(Report::Behind(waited))
    }
}

#[cfg(test)]
mod tests;
