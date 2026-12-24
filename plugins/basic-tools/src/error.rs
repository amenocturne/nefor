use std::io;

use serde_json::{Map, Value};

/// Why a call has no result. Its caller reads the text.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ToolError {
    #[error("file not found: {path}")]
    NotFound { path: String },
    #[error("path is a directory: {path}")]
    IsDirectory { path: String },
    #[error("path is not a regular file: {path}")]
    NotRegularFile { path: String },
    #[error("file appears to be binary: {path}")]
    BinaryContent { path: String },
    #[error("file too large ({size} bytes; cap is {cap} bytes): {path}")]
    TooLarge { size: u64, cap: u64, path: String },
    #[error("image file too large ({size} bytes; cap is {cap} bytes): {path}")]
    ImageTooLarge { size: u64, cap: u64, path: String },
    #[error("unsupported image format: {path}")]
    UnsupportedImage { path: String },
    #[error("file is not valid UTF-8: {path}")]
    NotUtf8 { path: String },
    #[error("io error reading {path}: {message}")]
    Io { path: String, message: String },
    #[error("invalid args for tool `{tool}`: {message}")]
    BadArgs { tool: &'static str, message: String },
    /// The system says the same about this as about a missing program.
    #[error("cannot run `{program}`: there is no folder `{cwd}` to run it in")]
    NoWorkingFolder { program: String, cwd: String },
    #[error("failed to spawn process `{program}`: {message}")]
    ProcessSpawn { program: String, message: String },
    #[error("process I/O failed while {doing}: {message}")]
    ProcessIo {
        doing: &'static str,
        message: String,
    },
    #[error("process timed out after {timeout_ms}ms; partial stdout: {stdout:?}; partial stderr: {stderr:?}")]
    ProcessTimeout {
        timeout_ms: u128,
        stdout: String,
        stderr: String,
    },
    #[error("process cancelled; partial stdout: {stdout:?}; partial stderr: {stderr:?}")]
    ProcessCancelled { stdout: String, stderr: String },
}

impl ToolError {
    pub(crate) fn bad_args(tool: &'static str, message: impl Into<String>) -> Self {
        Self::BadArgs {
            tool,
            message: message.into(),
        }
    }

    /// For `map_err`, after an operation on the file at `path`.
    pub(crate) fn at(path: &str) -> impl Fn(io::Error) -> Self + '_ {
        move |error| Self::Io {
            path: path.to_owned(),
            message: error.to_string(),
        }
    }
}

pub(crate) fn object<'a>(
    tool: &'static str,
    args: &'a Value,
) -> Result<&'a Map<String, Value>, ToolError> {
    args.as_object()
        .ok_or_else(|| ToolError::bad_args(tool, "args must be a JSON object"))
}
