use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LogDestination {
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

pub(crate) fn open_file(log_path: &Path) -> anyhow::Result<File> {
    use anyhow::Context;
    if let Some(parent) = log_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "creating directory {} for log file {}",
                parent.display(),
                log_path.display()
            )
        })?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("opening log file {}", log_path.display()))
}

pub(crate) fn resolve(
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

/// The terminal interface owns the screen, so its warnings, errors and panics
/// go where the engine's stderr goes.
pub(crate) fn install_terminal_diagnostics(destination: &LogDestination) -> anyhow::Result<()> {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let subscriber = fmt().with_env_filter(filter).with_ansi(false);
    match destination {
        LogDestination::File(path) => subscriber
            .with_writer(std::sync::Mutex::new(open_file(path)?))
            .try_init(),
        LogDestination::Stderr => subscriber.with_writer(std::io::stderr).try_init(),
    }
    .map_err(|err| anyhow::anyhow!(err))?;
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::capture();
        if backtrace.status() == std::backtrace::BacktraceStatus::Captured {
            tracing::error!("{info}\n{backtrace}");
        } else {
            tracing::error!("{info}");
        }
    }));
    Ok(())
}
