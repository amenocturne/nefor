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
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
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
