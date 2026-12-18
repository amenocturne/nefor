//! nefor Lua executor — the Lua VMs, the actor runtime and the `nefor.*` API a
//! config sees. It reaches the engine's message bus and processes over its
//! owned bus connection.

pub mod events;
mod executor_stdio;
pub mod lua;
pub mod paths;
pub mod plugin_registry;
