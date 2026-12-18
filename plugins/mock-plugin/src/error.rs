//! Domain errors for mock-plugin.
//!
//! `thiserror` for typed variants; no `anyhow` anywhere. Callers branch on
//! the variant, not on the `Display` string.

use std::path::PathBuf;

/// All failure modes inside mock-plugin.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MockError {
    #[error("stdin ended during script execution; accepted effects may have occurred")]
    InputEnded,

    #[error("stdout writer did not drain during teardown")]
    WriterDrain,

    #[error("script task failed: {0}")]
    Task(#[source] tokio::task::JoinError),

    /// User passed `--script <path>` but the file doesn't exist.
    #[error("script file not found: {0}")]
    ScriptNotFound(PathBuf),

    /// Script file existed but couldn't be read.
    #[error("failed to read script file: {0}")]
    ScriptRead(#[source] std::io::Error),

    /// Script parsed / executed but raised a Lua error.
    #[error("lua error: {0}")]
    Lua(#[from] mlua::Error),

    #[error(transparent)]
    WriterClosed(#[from] crate::wire::WriterClosed),

    #[error("stdin read failed: {0}")]
    Input(#[source] std::io::Error),
}
