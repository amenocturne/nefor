//! The folders a config lives in.

use std::path::{Path, PathBuf};

/// Where nefor keeps what it writes, for example `~/.local/share/nefor/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(PathBuf);

impl DataDir {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
