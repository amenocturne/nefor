//! Capability registry for basic-tools.
//!
//! One module per capability, each exposing its wire `NAME` and a `run(args)`
//! implementation. Model-facing tool definitions (descriptions, parameter
//! schemas, display contracts) live in Lua (`lua/libs/basic-tools`); this
//! plugin only executes capabilities and validates its own typed inputs.

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod prepared_write;
pub(crate) mod process;
pub(crate) mod process_exec;
pub(crate) mod read_file;
pub(crate) mod read_image;
pub(crate) mod shell_script;
pub(crate) mod write_file;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod write_preparations;

use std::path::Path;

use serde_json::{Map, Value};

use crate::error::ToolError;

/// Every capability this plugin executes.
pub(crate) const CAPABILITIES: &[&str] = &[
    read_file::NAME,
    read_image::NAME,
    write_file::NAME,
    process_exec::NAME,
    shell_script::NAME,
];

/// Run a non-process capability by name. Process capabilities go through
/// their cancellable streaming entry points instead.
pub(crate) async fn run_capability(name: &str, args: &Value) -> Result<Value, ToolError> {
    match name {
        read_file::NAME => read_file::run(args, read_file::configured_max_bytes())
            .await
            .map(Value::String),
        read_image::NAME => read_image::run(args).await,
        write_file::NAME => write_file::run(args).await.map(Value::String),
        process_exec::NAME => process_exec::run(args).await,
        shell_script::NAME => shell_script::run(args).await,
        other => Err(ToolError::BadArgs {
            tool: other.to_owned(),
            message: format!("unknown capability `{other}`"),
        }),
    }
}

/// The file a call wants to read. A relative path is taken from `cwd`, if the call has one.
fn file_to_read(tool: &str, args: &Map<String, Value>) -> Result<String, ToolError> {
    let bad_args = |message: &str| ToolError::BadArgs {
        tool: tool.into(),
        message: message.into(),
    };
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_args("missing required string field `path`"))?;
    if path.is_empty() {
        return Err(bad_args("`path` must be non-empty"));
    }
    match args.get("cwd").and_then(Value::as_str) {
        Some(cwd) if !cwd.is_empty() && !Path::new(path).is_absolute() => {
            Ok(Path::new(cwd).join(path).to_string_lossy().into_owned())
        }
        _ => Ok(path.to_owned()),
    }
}
