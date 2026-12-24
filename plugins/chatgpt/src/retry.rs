//! When to ask the service again after a failure, and for how long.

use std::time::{Duration, Instant};

use rand::Rng;

/// Delays double from the first to the longest, each a little off, so that clients which
/// failed together don't come back together. They go on while the next one still fits the
/// budget. Whoever waits cancels by dropping the future.
pub(crate) struct RetryPolicy {
    pub(crate) budget: Duration,
    pub(crate) first_delay_ms: u64,
    pub(crate) longest_delay_ms: u64,
    pub(crate) jitter_ms: i64,
}

impl RetryPolicy {
    /// `attempt` is 0 for the first retry. What the service asks for with `Retry-After` wins,
    /// up to the longest delay.
    pub(crate) fn delay(&self, attempt: u32, retry_after_sec: Option<u64>) -> Duration {
        if let Some(seconds) = retry_after_sec {
            return Duration::from_millis(seconds.saturating_mul(1_000).min(self.longest_delay_ms));
        }
        let factor = 1u64 << attempt.min(32);
        let doubled = self.first_delay_ms.saturating_mul(factor);
        let jitter = rand::thread_rng().gen_range(-self.jitter_ms..=self.jitter_ms);
        Duration::from_millis((doubled.min(self.longest_delay_ms) as i64 + jitter).max(0) as u64)
    }

    /// Whether one more wait fits the budget of a request that began at `started`.
    pub(crate) fn allows(&self, started: Instant, next_delay: Duration) -> bool {
        started.elapsed().saturating_add(next_delay) < self.budget
    }
}

/// `Retry-After` can also be a date, but this service sends seconds.
pub(crate) fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

/// Whether the request didn't reach the service, or no answer came. `is_connect()` alone
/// misses a failed DNS lookup or a socket dropped while writing: those are `is_request()`,
/// "error sending request for url …". Any other error would come again.
pub(crate) fn is_transient_transport(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    const POLICY: RetryPolicy = RetryPolicy {
        budget: Duration::from_secs(300),
        first_delay_ms: 1_000,
        longest_delay_ms: 30_000,
        jitter_ms: 500,
    };

    #[test]
    fn retry_after_counts_only_in_seconds() {
        let after = |value| {
            let mut headers = HeaderMap::new();
            headers.insert(RETRY_AFTER, HeaderValue::from_static(value));
            retry_after_seconds(&headers)
        };
        assert_eq!(after("12"), Some(12));
        assert_eq!(after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(after("soon"), None);
        assert_eq!(retry_after_seconds(&HeaderMap::new()), None);
    }

    #[test]
    fn delays_double_up_to_the_longest() {
        for (attempt, expected) in [
            (0, 1_000),
            (1, 2_000),
            (2, 4_000),
            (10, 30_000),
            (99, 30_000),
        ] {
            let delay = POLICY.delay(attempt, None).as_millis() as i64;
            assert!(
                (delay - expected).abs() <= POLICY.jitter_ms,
                "{attempt}: {delay}"
            );
        }
    }

    #[test]
    fn what_the_service_asks_for_wins_up_to_the_longest_delay() {
        assert_eq!(POLICY.delay(0, Some(5)), Duration::from_secs(5));
        assert_eq!(POLICY.delay(3, Some(5)), Duration::from_secs(5));
        assert_eq!(POLICY.delay(0, Some(999_999)), Duration::from_secs(30));
    }

    #[test]
    fn a_wait_must_end_before_the_budget_does() {
        let started = Instant::now();
        assert!(POLICY.allows(started, Duration::from_secs(30)));
        assert!(!POLICY.allows(started, POLICY.budget));
        assert!(!POLICY.allows(started, Duration::MAX));
    }
}
