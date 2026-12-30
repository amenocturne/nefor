//! `nefor-engine <command> [arguments]`: run the command as the engine's client.

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

#[derive(Debug, thiserror::Error)]
enum StartupError {
    #[error("non-UTF-8 argument")]
    NonUtf8Argument,
    #[error(transparent)]
    Logging(#[from] Box<dyn Error + Send + Sync>),
    #[error(transparent)]
    Runtime(#[from] std::io::Error),
    #[error(transparent)]
    Client(Box<dyn Error + Send + Sync>),
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            let _ = writeln!(io::stderr(), "Error: {error}");
            if let Some(cause) = error.source() {
                let _ = writeln!(io::stderr(), "\nCaused by:\n    {cause}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<i32, StartupError> {
    let command = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| StartupError::NonUtf8Argument))
        .collect::<Result<Vec<_>, _>>()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .with_writer(io::stderr)
        // Reporting a failed stderr write back to stderr can panic.
        .log_internal_errors(false)
        .try_init()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let code = runtime
        .block_on(nefor::run(&command))
        .map_err(|error| StartupError::Client(Box::new(error)))?;
    // Closes every pipe; the programs that still run see the end of their input.
    drop(runtime);
    Ok(code)
}
