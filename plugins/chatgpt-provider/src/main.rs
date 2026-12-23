//! chatgpt-provider CLI entry.
//!
//! Two operating modes:
//!
//! - `chatgpt-provider login [--no-open-browser]` — interactive OAuth
//!   bootstrap; persists tokens to disk so subsequent `serve` runs
//!   start in Connected state.
//! - `chatgpt-provider [serve] [--name …] [--model …] [--base-url …]` —
//!   JSON lines over stdio. The default subcommand: engines spawn the
//!   binary without args and the runtime takes over.

use anyhow::Context;
use clap::Parser;
use tokio::sync::mpsc;

use chatgpt_provider::auth::oauth::run_login;
use chatgpt_provider::auth::store::default_auth_path;
use chatgpt_provider::auth::AuthStore;
use chatgpt_provider::config::{Cli, Command};
use chatgpt_provider::dispatcher::Provider;
use chatgpt_provider::error::ChatgptError;
use chatgpt_provider::installation::{default_installation_path, read_or_generate};
use chatgpt_provider::responses::{ResponsesClient, StreamLimits, DEFAULT_ORIGINATOR};
use chatgpt_provider::transport::{ready_line, send_line, spawn_stdin_reader, spawn_stdout_writer};

const CHANNEL_CAP: usize = 256;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    match cli.command {
        Some(Command::Login(args)) => {
            let path = default_auth_path().context("resolving auth file path")?;
            let td = run_login(args.open_browser, &path)
                .await
                .context("OAuth login flow failed")?;
            eprintln!("login complete; tokens at {}", path.display());
            if let Some(acc) = &td.account_id {
                eprintln!("chatgpt_account_id: {acc}");
            }
            Ok(())
        }
        None => {
            // No subcommand → plugin mode. Engines spawn the binary
            // with `--name`/`--base-url` and we take over stdio.
            let result = run_serve(&cli).await;
            // Dispatcher-owned work has settled before serve returns. A DNS
            // lookup can still block one of the runtime's threads; don't wait.
            match result {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    tracing::error!(%error, "serve loop failed");
                    std::process::exit(1);
                }
            }
        }
    }
}

async fn run_serve(cli: &Cli) -> Result<(), ChatgptError> {
    // A bug in any task ends the process. Its request would never be answered
    // otherwise, and nobody would know.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(101);
    }));

    let (out, writer) = spawn_stdout_writer(CHANNEL_CAP);
    let (input, lines) = mpsc::channel(CHANNEL_CAP);
    spawn_stdin_reader(input);
    send_line(&out, ready_line()).await?;
    tracing::info!(provider = %cli.provider_name, base_url = %cli.base_url, "ready");

    let installation = read_or_generate(&default_installation_path()?)?;
    let auth = AuthStore::load_from_disk(&default_auth_path()?).await?;
    let client = ResponsesClient::new(
        cli.base_url.clone(),
        installation,
        DEFAULT_ORIGINATOR.to_string(),
        StreamLimits::from(cli),
    )?;
    let provider = Provider::new(&cli.provider_name, auth, client, out);
    provider.announce().await?;
    let result = provider.serve(lines).await;
    // Serving dropped the last sender, so the writer ends once all is written.
    if let Err(error) = writer.await {
        panic!("stdout writer failed: {error}");
    }
    Ok(result?)
}
