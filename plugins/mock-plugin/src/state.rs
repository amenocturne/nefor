//! Shared plugin state.
//!
//! Kept tiny and ADT-flavoured: readiness is an enum, not a bool pair.
//! Callbacks registered from Lua observe the state via the `nefor.state`
//! read-only accessor.

/// Lifecycle position of the plugin.
///
/// Encoded as an enum (not two booleans) so "ready but also shutting down"
/// is unrepresentable. The Lua-facing name is the snake_case variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PluginState {
    /// The script is executing. `{"ready":true}` must be the first line the
    /// plugin writes, so `nefor.emit` is an error here.
    Loading,
    /// The ready line is written. `nefor.emit` is live and incoming
    /// messages are dispatched to Lua handlers.
    Ready,
    /// Stdin has closed. The `on_shutdown` handler runs; then the process
    /// exits.
    ShuttingDown,
}

impl PluginState {
    /// Lua-facing name. Stable — tests and scripts may match on it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            PluginState::Loading => "loading",
            PluginState::Ready => "ready",
            PluginState::ShuttingDown => "shutting_down",
        }
    }
}
