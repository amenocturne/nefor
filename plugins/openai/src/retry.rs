//! When to ask the service again after a failure. The README has the rules.

use std::time::Duration;

use serde_json::json;
use tokio::time::Instant;

use crate::config::RetryPolicy;
use crate::service::Failure;
use crate::Events;

/// What broke, for a failure that can be over the next time.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Broken {
    /// Not one byte of an answer came.
    Transport,
    /// The answer broke off, whatever had come of it.
    Stream,
    RateLimit,
    Server,
}

impl Broken {
    fn name(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Stream => "stream_transport",
            Self::RateLimit => "rate_limit",
            Self::Server => "server",
        }
    }
}

/// The attempts of one request so far.
pub(crate) struct Attempts<'a> {
    policy: &'a RetryPolicy,
    round: u32,
    attempt: u32,
    total: u32,
    /// Whether the service was too busy in this round. Only then is there another round.
    rate_limited: bool,
}

impl<'a> Attempts<'a> {
    pub(crate) fn new(policy: &'a RetryPolicy) -> Self {
        Self {
            policy,
            round: 1,
            attempt: 1,
            total: 0,
            rate_limited: false,
        }
    }

    /// Returns when it is time for the next attempt, or the failure if there is none.
    pub(crate) async fn wait_after(
        &mut self,
        failure: Failure,
        events: &Events,
    ) -> Result<(), Failure> {
        let Some(broken) = failure.broken else {
            return Err(failure);
        };
        let RetryPolicy {
            max_rounds,
            max_attempts,
            ..
        } = *self.policy;
        let (round, attempt) = (self.round, self.attempt);
        self.total += 1;
        self.rate_limited |= broken == Broken::RateLimit;
        let round_over = attempt == max_attempts;

        let category = broken.name();
        let status = failure.status.filter(|_| broken != Broken::Stream);
        let status = status.map_or_else(
            || format!(": {}", failure.message),
            |status| format!(" HTTP {status}"),
        );
        let place = format!("round {round}/{max_rounds} attempt {attempt}/{max_attempts}");
        let mut counts = json!({
            "round": round, "max_rounds": max_rounds, "attempt": attempt, "max_attempts": max_attempts,
            "total_attempts": self.total, "category": category, "status": failure.status,
        });
        if round_over && (!self.rate_limited || round == max_rounds) {
            let reason = if self.rate_limited {
                "rounds_exhausted"
            } else {
                "attempts_exhausted"
            };
            counts["reason"] = reason.into();
            let message = format!(
                "{reason}: {place}; {category}{status}; {} sends",
                self.total
            );
            return Err(Failure {
                message,
                retry: Some(counts),
                ..failure
            });
        }

        let asked_for = failure
            .not_before
            .map(|time| time.saturating_duration_since(Instant::now()));
        let delay = self.delay(round_over).max(asked_for.unwrap_or_default());
        let delay_ms = delay.as_millis() as u64;
        let (next_round, next_attempt) = if round_over {
            (round + 1, 1)
        } else {
            (round, attempt + 1)
        };
        counts["phase"] = if round_over { "round" } else { "attempt" }.into();
        counts["next_round"] = next_round.into();
        counts["next_attempt"] = next_attempt.into();
        counts["delay_ms"] = delay_ms.into();
        counts["failure_message"] = failure.message.into();
        counts["message"] = format!(
            "{category}{status}; {place}; next round {next_round} attempt {next_attempt} in {delay_ms}ms"
        ).into();
        events.send("retry", counts).await;
        tokio::time::sleep(delay).await;

        self.rate_limited &= !round_over;
        (self.round, self.attempt) = (next_round, next_attempt);
        Ok(())
    }

    /// What the policy says, before the service is asked.
    fn delay(&self, round_over: bool) -> Duration {
        let policy = self.policy;
        let longer = 1.0 + f64::from(policy.jitter_bps) / 10_000.0 * rand::random::<f64>();
        let ms = if round_over {
            policy.round_cooldown_ms as f64 * longer
        } else {
            let growth = policy.backoff_multiplier.powf(f64::from(self.attempt - 1));
            let longest = policy.max_delay_ms as f64;
            (policy.initial_delay_ms as f64 * growth * longer).min(longest)
        };
        Duration::from_millis(ms as u64)
    }
}
