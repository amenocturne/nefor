//! Where trouble is written while the terminal is in use: into a file, or on stderr if the person
//! wants so.

use std::env;
use std::fs::{create_dir_all, File};
use std::io;
use std::path::{absolute, Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::EnvFilter;

/// The file, or none for stderr.
pub(crate) fn choose(flag: Option<&Path>, data: &Path) -> io::Result<Option<PathBuf>> {
    let from_env = |name| env::var_os(name).filter(|value| !value.is_empty());
    if from_env("NEFOR_LOG_STDERR").is_some() {
        return Ok(None);
    }
    let chosen = flag.map(PathBuf::from);
    match chosen.or_else(|| from_env("NEFOR_LOG_FILE").map(PathBuf::from)) {
        Some(file) => absolute(file).map(Some),
        None => Ok(Some(data.join("logs/nefor.log"))),
    }
}

pub(crate) fn open(file: &Path) -> Result<File> {
    if let Some(directory) = file.parent() {
        create_dir_all(directory).with_context(|| {
            let (directory, file) = (directory.display(), file.display());
            format!("creating directory {directory} for log file {file}")
        })?;
    }
    File::options()
        .create(true)
        .append(true)
        .open(file)
        .with_context(|| format!("opening log file {}", file.display()))
}

/// Write the warnings, errors and panics of `nefor` itself there.
pub(crate) fn write_diagnostics(file: Option<&Path>) -> Result<()> {
    let writer = match file {
        Some(file) => BoxMakeWriter::new(Mutex::new(open(file)?)),
        None => BoxMakeWriter::new(io::stderr),
    };
    let filter = EnvFilter::try_from_default_env();
    tracing_subscriber::fmt()
        .with_env_filter(filter.unwrap_or_else(|_| EnvFilter::new("warn")))
        .with_ansi(false)
        .with_writer(writer)
        .init();
    std::panic::set_hook(Box::new(|panic| {
        let backtrace = std::backtrace::Backtrace::capture();
        tracing::error!("{panic}\n{backtrace}");
    }));
    Ok(())
}
