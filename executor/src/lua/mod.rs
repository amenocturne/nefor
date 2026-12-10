//! The executor hosts the composition VM; plugins remain separate processes on the engine’s bus.

pub mod bindings;
pub mod error;
#[doc(hidden)]
pub mod executor;
#[cfg(unix)]
#[doc(hidden)]
pub mod executor_child;

pub mod log;
pub mod vm;

pub use error::LuaError;
pub use vm::LuaHost;
