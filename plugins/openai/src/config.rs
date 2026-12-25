//! What the program is started with. lua/openai/init.lua puts the arguments together.

use clap::Parser;
use serde::Deserialize;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "openai-provider",
    about = "Streams the answers of any service that speaks OpenAI's chat completions, as JSON lines."
)]
pub(crate) struct Config {
    /// Where the service is, without the /v1.
    #[arg(long)]
    pub(crate) base_url: String,

    /// When to try again, as JSON. config/providers.lua of the example agent explains the fields.
    #[arg(long, value_parser = retry_policy)]
    pub(crate) retry_policy: RetryPolicy,

    /// Kept with the reasoning a model returns. Only an instance with the same name
    /// gives it back to the model.
    #[arg(long, default_value = "openai")]
    pub(crate) name: String,

    /// The header for the key. `Authorization` gets `Bearer <key>`, any other one the key alone.
    #[arg(long, default_value = "Authorization")]
    pub(crate) auth_header: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetryPolicy {
    pub(crate) max_attempts: u32,
    pub(crate) max_rounds: u32,
    pub(crate) backoff_multiplier: f64,
    pub(crate) initial_delay_ms: u64,
    pub(crate) max_delay_ms: u64,
    pub(crate) round_cooldown_ms: u64,
    pub(crate) jitter_bps: u32,
    pub(crate) connect_timeout_ms: u64,
    /// For the list of models.
    pub(crate) short_request_timeout_ms: u64,
    pub(crate) response_headers_timeout_ms: u64,
    /// Longest wait for any data, keep-alive comments included.
    #[serde(default = "five_minutes")]
    pub(crate) stream_idle_timeout_ms: u64,
    /// Longest wait for an event. A working service can send only comments
    /// for a while, so this is the more patient of the two.
    #[serde(default = "fifteen_minutes")]
    pub(crate) stream_event_timeout_ms: u64,
}

fn five_minutes() -> u64 {
    300_000
}

fn fifteen_minutes() -> u64 {
    900_000
}

fn retry_policy(json: &str) -> Result<RetryPolicy, String> {
    let policy: RetryPolicy = serde_json::from_str(json).map_err(|error| error.to_string())?;
    if policy.max_attempts == 0 || policy.max_rounds == 0 {
        return Err("`max_attempts` and `max_rounds` must be at least 1".into());
    }
    if policy.backoff_multiplier < 1.0 {
        return Err("`backoff_multiplier` must be at least 1".into());
    }
    if policy.initial_delay_ms > policy.max_delay_ms {
        return Err("`initial_delay_ms` is longer than `max_delay_ms`".into());
    }
    let timeouts = [
        policy.connect_timeout_ms,
        policy.short_request_timeout_ms,
        policy.response_headers_timeout_ms,
        policy.stream_idle_timeout_ms,
        policy.stream_event_timeout_ms,
    ];
    if timeouts.contains(&0) {
        return Err("a timeout of 0 would end every request".into());
    }
    Ok(policy)
}
