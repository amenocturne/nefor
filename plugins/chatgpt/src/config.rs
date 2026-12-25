//! What the program is started with. lua/chatgpt/init.lua puts the arguments together.

use std::time::Duration;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "chatgpt-provider",
    about = "Talks to ChatGPT with the login of a subscription, as JSON lines."
)]
pub(crate) struct Config {
    /// Kept with what a model returns. Only an instance with the same name gives it back
    /// to the model.
    #[arg(long, default_value = "chatgpt")]
    pub(crate) name: String,

    /// Where the service is.
    #[arg(long, default_value = "https://chatgpt.com/backend-api/codex")]
    pub(crate) base_url: String,

    /// The longest wait for the headers of an answer, and for all of an error.
    #[arg(long, default_value = "120000", value_parser = milliseconds)]
    pub(crate) response_headers_timeout_ms: Duration,

    /// The longest wait for the next event of an answer, and for an image.
    #[arg(long, default_value = "300000", value_parser = milliseconds)]
    pub(crate) stream_idle_timeout_ms: Duration,

    /// The longest wait for a connection.
    #[arg(long, default_value = "10000", value_parser = milliseconds)]
    pub(crate) connect_timeout_ms: Duration,

    /// The longest wait for a whole answer to a short request: the models, the limits, the web.
    #[arg(long, default_value = "120000", value_parser = milliseconds)]
    pub(crate) short_request_timeout_ms: Duration,

    /// The longest wait between two attempts, also when the service asks for a longer one.
    #[arg(long, default_value = "30000")]
    pub(crate) max_delay_ms: u64,

    /// Where a test signs in. No browser opens then, and any port will do.
    #[arg(long, hide = true, global = true)]
    pub(crate) issuer: Option<String>,

    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Sign in with a browser, and save the login for the next start.
    Login,
}

fn milliseconds(text: &str) -> Result<Duration, String> {
    match text.parse() {
        Ok(0) => Err("a timeout of 0 would end every request".into()),
        Ok(ms) => Ok(Duration::from_millis(ms)),
        Err(error) => Err(error.to_string()),
    }
}
