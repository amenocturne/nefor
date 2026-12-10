//! Tracing setup.
//!
//! File mode never writes live log records to stderr, so output cannot scroll
//! a terminal UI's alternate-screen buffer behind its renderer. Fatal and
//! abnormal-exit diagnostics are printed at the process boundary after
//! terminal-owning plugins shut down; stderr mode remains for headless runs
//! and debugging.

use std::fs::OpenOptions;
use std::path::PathBuf;

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::{SubscriberInitExt, TryInitError};
use tracing_subscriber::{fmt, EnvFilter, Layer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogDestination {
    File(PathBuf),
    Stderr,
}

impl std::fmt::Display for LogDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(path) => path.display().fmt(f),
            Self::Stderr => f.write_str("stderr"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LogInitError {
    #[error("failed to open log file {path:?}: {source}")]
    OpenFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Init(#[from] TryInitError),
}

/// Initialize the global tracing subscriber, creating parent directories and
/// appending to existing files in file mode.
pub fn init(destination: &LogDestination) -> Result<(), LogInitError> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let LogDestination::File(log_path) = destination else {
        fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .finish()
            .try_init()?;
        return Ok(());
    };

    if let Some(parent) = log_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|source| LogInitError::OpenFile {
            path: log_path.to_path_buf(),
            source,
        })?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|source| LogInitError::OpenFile {
            path: log_path.to_path_buf(),
            source,
        })?;

    let file_layer = fmt::layer()
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .with_filter(filter);

    tracing_subscriber::registry().with(file_layer).try_init()?;
    Ok(())
}

pub fn resolve(
    cli_file: Option<&std::path::Path>,
    data_dir: &std::path::Path,
    get_env: impl Fn(&str) -> Option<String>,
) -> LogDestination {
    if get_env("NEFOR_LOG_STDERR").is_some_and(|value| !value.is_empty()) {
        return LogDestination::Stderr;
    }
    let file = cli_file
        .map(std::path::Path::to_path_buf)
        .or_else(|| {
            get_env("NEFOR_LOG_FILE")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| data_dir.join("logs/nefor.log"));
    LogDestination::File(file)
}
