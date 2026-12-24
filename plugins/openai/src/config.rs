//! What the program is started with. lua/openai/init.lua puts the arguments together.
//!
//! ```console
//! openai-provider \
//!   --base-url http://localhost:11434 \
//!   --retry-policy '{"max_attempts":8,"max_rounds":6,"backoff_multiplier":2,"initial_delay_ms":500,"max_delay_ms":30000,"round_cooldown_ms":60000,"jitter_bps":1000,"response_headers_timeout_ms":120000}'
//! ```

use clap::Parser;

/// Explicit per-instance transport budget, checked once at the CLI boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    pub(crate) max_attempts: usize,
    pub(crate) max_rounds: usize,
    pub(crate) backoff_multiplier: f64,
    pub(crate) initial_delay_ms: u64,
    pub(crate) max_delay_ms: u64,
    pub(crate) round_cooldown_ms: u64,
    pub(crate) jitter_bps: u64,
    pub(crate) response_headers_timeout_ms: u64,
    /// Longest wait for any data, keep-alive comments included.
    pub(crate) stream_idle_timeout_ms: u64,
    /// Longest wait for an event. A working upstream can send only comments
    /// for a while, so this is the more patient of the two.
    pub(crate) stream_event_timeout_ms: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRetryPolicy {
    max_attempts: usize,
    max_rounds: usize,
    backoff_multiplier: f64,
    initial_delay_ms: u64,
    max_delay_ms: u64,
    round_cooldown_ms: u64,
    jitter_bps: u64,
    response_headers_timeout_ms: u64,
    #[serde(default = "default_stream_idle_timeout_ms")]
    stream_idle_timeout_ms: u64,
    #[serde(default = "default_stream_event_timeout_ms")]
    stream_event_timeout_ms: u64,
}

fn default_stream_event_timeout_ms() -> u64 {
    900_000
}

fn default_stream_idle_timeout_ms() -> u64 {
    300_000
}

impl RetryPolicy {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: RawRetryPolicy = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let policy = Self {
            max_attempts: raw.max_attempts,
            max_rounds: raw.max_rounds,
            backoff_multiplier: raw.backoff_multiplier,
            initial_delay_ms: raw.initial_delay_ms,
            max_delay_ms: raw.max_delay_ms,
            round_cooldown_ms: raw.round_cooldown_ms,
            jitter_bps: raw.jitter_bps,
            response_headers_timeout_ms: raw.response_headers_timeout_ms,
            stream_idle_timeout_ms: raw.stream_idle_timeout_ms,
            stream_event_timeout_ms: raw.stream_event_timeout_ms,
        };
        if !policy.backoff_multiplier.is_finite()
            || policy.backoff_multiplier < 1.0
            || policy.max_attempts == 0
            || policy.max_rounds == 0
            || policy.response_headers_timeout_ms == 0
            || policy.stream_idle_timeout_ms == 0
            || policy.stream_event_timeout_ms == 0
            || policy.initial_delay_ms > policy.max_delay_ms
            || policy.jitter_bps > 10000
        {
            return Err(
                "invalid retry policy multiplier (finite and >= 1), counts, delay bounds, jitter or timeouts".into(),
            );
        }
        policy
            .max_attempts
            .checked_mul(policy.max_rounds)
            .ok_or("retry attempt product overflows")?;
        let cooldown = policy
            .round_cooldown_ms
            .checked_add(
                ((u128::from(policy.round_cooldown_ms) * u128::from(policy.jitter_bps)) / 10000)
                    .try_into()
                    .map_err(|_| "retry cooldown jitter overflows")?,
            )
            .ok_or("retry cooldown overflows")?;
        for ms in [
            policy.max_delay_ms,
            cooldown,
            policy.response_headers_timeout_ms,
            policy.stream_idle_timeout_ms,
            policy.stream_event_timeout_ms,
        ] {
            std::time::Instant::now()
                .checked_add(std::time::Duration::from_millis(ms))
                .ok_or("retry timer is not representable")?;
        }
        Ok(policy)
    }
}

impl std::str::FromStr for RetryPolicy {
    type Err = String;
    fn from_str(json: &str) -> Result<Self, Self::Err> {
        Self::from_json(json)
    }
}

#[derive(Debug, Clone, PartialEq, Parser)]
#[command(
    name = "openai-provider",
    about = "Streams chat completions of any OpenAI-compatible endpoint (Ollama, Groq, OpenRouter, OpenAI, vLLM, …) as JSON lines."
)]
pub struct Config {
    /// Required closed JSON transport retry policy; Lua configuration owns all values.
    #[arg(long)]
    pub retry_policy: RetryPolicy,

    /// Kept with the reasoning a model returns. Only an instance with the same name
    /// gives it back to the model.
    #[arg(long = "name", default_value = "openai")]
    pub provider_name: String,

    /// Base URL for the OpenAI-compatible server. Defaults to Ollama's
    /// local listen address. Trailing slash trimmed automatically.
    #[arg(long = "base-url", default_value = "http://localhost:11434", value_parser = trim_trailing_slash)]
    pub base_url: String,

    /// HTTP header to carry the API key. Default `Authorization` uses
    /// the standard `Authorization: Bearer <key>` form. A custom value
    /// (e.g. `Nestor-Token`) sends the key raw under that header name —
    /// no `Bearer` prefix. Required for OpenAI-compatible backends that
    /// gate on a non-standard header name.
    #[arg(long = "auth-header", default_value = "Authorization")]
    pub auth_header: String,
}

impl Config {
    /// Full endpoint URL for chat completions.
    pub fn chat_endpoint(&self) -> String {
        format!("{}/v1/chat/completions", self.base_url)
    }
}

fn trim_trailing_slash(s: &str) -> Result<String, String> {
    Ok(s.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: &str = r#"{"max_attempts":8,"max_rounds":1,"backoff_multiplier":2,"initial_delay_ms":500,"max_delay_ms":30000,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#;

    #[test]
    fn the_plugin_starts_the_program_with_arguments_it_accepts() {
        use mlua::LuaSerdeExt;
        let lua = mlua::Lua::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let package: mlua::Table = lua.globals().get("package").unwrap();
        package
            .set(
                "path",
                format!("{}/plugins/openai/lua/?/init.lua", root.display()),
            )
            .unwrap();
        let json = lua.create_table().unwrap();
        json.set(
            "encode",
            lua.create_function(|lua, value: mlua::Value| {
                let value: serde_json::Value = lua.from_value(value)?;
                serde_json::to_string(&value).map_err(mlua::Error::external)
            })
            .unwrap(),
        )
        .unwrap();
        let nefor = lua.create_table().unwrap();
        nefor.set("json", json).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        let command: Vec<String> = lua
            .load(
                r#"
            local command
            nefor.json.decode = function() end
            nefor.spawn = function(options)
              command = options.command
              return { write = function() return true end }
            end
            require("openai").start {
              base_url = "http://local/v1", name = "custom", program = "openai-provider",
              retry = { max_attempts = 2, max_rounds = 3, backoff_multiplier = 1.5, initial_delay_ms = 0,
                max_delay_ms = 0, round_cooldown_ms = 9, jitter_bps = 0, response_headers_timeout_ms = 30 },
            }:connect()
            return command
        "#,
            )
            .eval()
            .and_then(|value| lua.from_value(value))
            .unwrap();
        let parsed = Config::try_parse_from(&command).unwrap();
        assert_eq!(parsed.provider_name, "custom");
        assert_eq!(parsed.base_url, "http://local");
        assert_eq!(parsed.retry_policy.max_attempts, 2);
        assert_eq!(parsed.retry_policy.max_rounds, 3);
        assert_eq!(parsed.retry_policy.backoff_multiplier, 1.5);
    }

    #[test]
    fn retry_policy_is_required_and_closed() {
        assert!(Config::try_parse_from(["openai-provider"]).is_err());
        let valid: serde_json::Value = serde_json::from_str(POLICY).unwrap();
        for field in valid.as_object().unwrap().keys() {
            let mut missing = valid.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(
                RetryPolicy::from_json(&missing.to_string()).is_err(),
                "missing {field}"
            );
            for invalid in [
                serde_json::Value::Null,
                serde_json::json!(true),
                serde_json::json!("1"),
                serde_json::json!(-1),
                serde_json::json!(1.5),
                serde_json::from_str("18446744073709551616").unwrap(),
            ] {
                if field == "backoff_multiplier" && invalid.as_f64().is_some_and(|v| v >= 1.0) {
                    continue;
                }
                let mut malformed = valid.clone();
                malformed[field] = invalid;
                assert!(
                    RetryPolicy::from_json(&malformed.to_string()).is_err(),
                    "field {field}: {malformed}"
                );
            }
        }
        for invalid in ["0", "0.5", "-1", "1e400", "NaN", "Infinity", "-Infinity"] {
            let malformed = POLICY.replace(
                "\"backoff_multiplier\":2",
                &format!("\"backoff_multiplier\":{invalid}"),
            );
            assert!(RetryPolicy::from_json(&malformed).is_err(), "{invalid}");
        }
        let mut extra = valid.clone();
        extra["unknown"] = serde_json::json!(1);
        assert!(RetryPolicy::from_json(&extra.to_string()).is_err());
        for (field, invalid) in [
            ("max_attempts", 0),
            ("max_rounds", 0),
            ("response_headers_timeout_ms", 0),
            ("jitter_bps", 10001),
            ("initial_delay_ms", 30001),
        ] {
            let mut malformed = valid.clone();
            malformed[field] = serde_json::json!(invalid);
            assert!(RetryPolicy::from_json(&malformed.to_string()).is_err());
        }
        let mut overflow = valid.clone();
        overflow["max_attempts"] = serde_json::json!(usize::MAX);
        overflow["max_rounds"] = serde_json::json!(2);
        assert!(RetryPolicy::from_json(&overflow.to_string()).is_err());
        overflow = valid.clone();
        overflow["round_cooldown_ms"] = serde_json::json!(u64::MAX);
        overflow["jitter_bps"] = serde_json::json!(10000);
        assert!(RetryPolicy::from_json(&overflow.to_string()).is_err());
        assert_eq!(RetryPolicy::from_json(POLICY).unwrap().max_attempts, 8);
    }

    #[test]
    fn retry_policy_admits_explicit_zero_delay_and_custom_budgets() {
        let policy = RetryPolicy::from_json(r#"{"max_attempts":2,"max_rounds":3,"backoff_multiplier":2,"initial_delay_ms":0,"max_delay_ms":0,"round_cooldown_ms":0,"jitter_bps":10000,"response_headers_timeout_ms":1}"#).unwrap();
        assert_eq!(
            (
                policy.max_attempts,
                policy.max_rounds,
                policy.initial_delay_ms
            ),
            (2, 3, 0)
        );
        let args = ["openai-provider", "--retry-policy", POLICY];
        assert_eq!(
            Config::try_parse_from(args).unwrap().retry_policy,
            RetryPolicy::from_json(POLICY).unwrap()
        );
    }

    #[test]
    fn chat_endpoint_appends_path() {
        assert_eq!(
            parse(&[]).chat_endpoint(),
            "http://localhost:11434/v1/chat/completions"
        );
    }

    fn parse(args: &[&str]) -> Config {
        Config::try_parse_from(
            ["openai-provider", "--retry-policy", POLICY]
                .iter()
                .chain(args),
        )
        .expect("parse args")
    }

    #[test]
    fn everything_but_the_retry_policy_has_a_default() {
        let c = parse(&[]);
        assert_eq!(c.provider_name, "openai");
        assert_eq!(c.base_url, "http://localhost:11434");
        assert_eq!(c.auth_header, "Authorization");
    }

    #[test]
    fn auth_header_flag_overrides_default() {
        let c = parse(&["--auth-header", "Nestor-Token"]);
        assert_eq!(c.auth_header, "Nestor-Token");
    }

    #[test]
    fn base_url_flag_trims_trailing_slash() {
        let c = parse(&["--base-url", "https://api.groq.com/openai/"]);
        assert_eq!(c.base_url, "https://api.groq.com/openai");
    }
}
