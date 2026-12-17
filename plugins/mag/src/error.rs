// Domain errors for the mag plugin.
//
// Line I/O failures, Lua and kernel loading failures. `anyhow` is not used — the binary
// surfaces `MagError` directly at the `main.rs` boundary.

/// Errors the mag plugin can fail with.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MagError {
    /// Reading a line from stdin failed.
    #[error("stdin read failed: {0}")]
    Input(#[from] std::io::Error),

    /// The stdout writer stopped, so nothing more can be written.
    #[error("stdout writer closed")]
    WriterClosed,

    #[error("MAG compiler task failed: {0}")]
    CompilerTask(#[from] tokio::task::JoinError),

    /// Error raised inside the embedded Lua VM.
    #[error("lua error: {0}")]
    Lua(#[from] mlua::Error),

    /// The graph runtime refused or failed a call.
    #[error("graph runtime: {0}")]
    Graph(String),

    /// The kernel source file could not be read from disk.
    #[error("failed to read kernel {path}: {source}")]
    KernelRead {
        /// Path we tried to read.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },

    /// The kernel chunk evaluated to something other than a table.
    #[error("kernel {path} did not return a table (got {got})")]
    KernelNotTable {
        /// Path of the offending kernel.
        path: String,
        /// Lua type name of what it returned instead.
        got: String,
    },

    /// An explicit data root was requested without a usable path.
    #[error("--data-root requires a non-empty path in the form --data-root=<path>")]
    MissingDataRoot,

    /// Launch arguments must be representable in the host's string settings.
    #[error("launch arguments must be valid UTF-8")]
    InvalidLaunchArgument,

    /// No kernel path could be resolved from argv or the environment.
    #[error(
        "no kernel path: pass --kernel <path>, or thread --lua-root so \
         <lua-root>/../plugins/mag/lua/mag-kernel/work-host.lua resolves"
    )]
    NoKernelPath,
}
