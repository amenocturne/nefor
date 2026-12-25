//! When to ask again after a failure. The README has the rules.

use std::time::{Duration, Instant};

use rand::Rng;
use serde_json::{json, Value};

use crate::service::Failure;

/// For what somebody waits for: it gives up at some point.
pub(crate) struct Retries {
    started: Instant,
    attempt: u32,
    within: Duration,
    first_ms: u64,
    longest_ms: u64,
}

impl Retries {
    /// For the model list and to shorten a conversation.
    pub(crate) fn for_minutes(longest_ms: u64) -> Self {
        Self::new(300, 1_000, longest_ms)
    }

    /// For a token refresh.
    pub(crate) fn for_one_minute() -> Self {
        Self::new(60, 500, 8_000)
    }

    fn new(seconds: u64, first_ms: u64, longest_ms: u64) -> Self {
        Self {
            started: Instant::now(),
            attempt: 0,
            within: Duration::from_secs(seconds),
            first_ms: first_ms.min(longest_ms),
            longest_ms,
        }
    }

    /// How long to wait before the next attempt, if there is one. The delays double, each a
    /// little off, so that clients which failed together don't come back together.
    pub(crate) fn delay(&mut self, failure: &Failure) -> Option<Duration> {
        let doubled = (self.first_ms << self.attempt.min(16)).min(self.longest_ms);
        let off = rand::thread_rng().gen_range(0..=self.first_ms);
        let own = Duration::from_millis(doubled + off - self.first_ms / 2);
        let longest = Duration::from_millis(self.longest_ms);
        let delay = own.max(failure.retry_after.unwrap_or_default().min(longest));
        self.attempt += 1;
        (failure.passing && self.started.elapsed() + delay < self.within).then_some(delay)
    }
}

/// For an answer, which is asked for until it comes. A random delay up to a limit that
/// doubles.
pub(crate) fn delay_of_answer(attempt: u32, failure: &Failure, longest_ms: u64) -> Duration {
    let limit = (200_u64 << (attempt - 1).min(16)).min(longest_ms);
    let own = Duration::from_millis(rand::thread_rng().gen_range(0..=limit));
    let longest = Duration::from_millis(longest_ms);
    own.max(failure.retry_after.unwrap_or_default().min(longest))
}

/// What whoever asked is told of it.
pub(crate) fn told(attempt: u32, delay: Duration, failure: &Failure) -> Value {
    json!({
        "attempt": attempt, "delay_ms": delay.as_millis() as u64, "category": failure.category,
        "status": failure.status, "message": failure.summary, "failure_message": failure.summary,
        "error": failure.message,
    })
}
