//! CLI surface for the chatgpt-provider binary.

use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::responses::StreamLimits;

pub const DEFAULT_PROVIDER_NAME: &str = "chatgpt";
pub const DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

#[derive(Debug, Clone, Parser)]
#[command(
    name = "chatgpt-provider",
    about = "JSON-lines plugin: talks to OpenAI's Responses API with ChatGPT-subscription OAuth credentials."
)]
pub struct Cli {
    #[arg(long = "name", default_value = DEFAULT_PROVIDER_NAME, global = true)]
    pub provider_name: String,

    #[arg(long = "base-url", default_value = DEFAULT_BASE_URL, value_parser = trim_trailing_slash, global = true)]
    pub base_url: String,

    /// How long a request may wait for response headers before it is retried.
    #[arg(long = "response-headers-timeout-ms", default_value_t = StreamLimits::default().response_headers.as_millis() as u64, value_parser = clap::value_parser!(u64).range(1..), global = true)]
    pub response_headers_timeout_ms: u64,

    /// How long a response stream may go without an SSE event before the
    /// request is retried.
    #[arg(long = "stream-idle-timeout-ms", default_value_t = StreamLimits::default().idle.as_millis() as u64, value_parser = clap::value_parser!(u64).range(1..), global = true)]
    pub stream_idle_timeout_ms: u64,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Run the OAuth PKCE login flow and persist tokens to disk.
    Login(LoginArgs),
}

#[derive(Debug, Clone, clap::Args)]
pub struct LoginArgs {
    #[arg(long, default_value_t = true)]
    pub open_browser: bool,
}

impl From<&Cli> for StreamLimits {
    fn from(cli: &Cli) -> Self {
        Self {
            response_headers: Duration::from_millis(cli.response_headers_timeout_ms),
            idle: Duration::from_millis(cli.stream_idle_timeout_ms),
        }
    }
}

fn trim_trailing_slash(s: &str) -> Result<String, String> {
    Ok(s.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_subcommand_parses_with_defaults() {
        let cli = Cli::try_parse_from(["chatgpt-provider"]).expect("parse");
        assert!(cli.command.is_none());
        assert_eq!(cli.provider_name, DEFAULT_PROVIDER_NAME);
        assert_eq!(cli.base_url, DEFAULT_BASE_URL);
    }

    #[test]
    fn name_and_base_url_are_configurable() {
        let cli = Cli::try_parse_from([
            "chatgpt-provider",
            "--name",
            "alt",
            "--base-url",
            "https://example.com/api/",
        ])
        .expect("parse");
        assert_eq!(cli.provider_name, "alt");
        assert_eq!(cli.base_url, "https://example.com/api");
    }

    #[test]
    fn login_subcommand_parses() {
        let cli = Cli::try_parse_from(["chatgpt-provider", "login"]).expect("parse");
        assert!(matches!(cli.command, Some(Command::Login(_))));
    }
}
