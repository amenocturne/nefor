//! nefor Lua executor — the Lua VMs, the actor runtime and the `nefor.*` API a
//! config sees. It reaches the engine's message bus and processes over its
//! owned NCP stdio connection ([`executor_stdio`]).

#[cfg(unix)]
pub mod child;
pub mod events;
pub mod executor_stdio;
pub mod lua;
pub mod paths;
