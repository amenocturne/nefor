//! The executor hosts the composition VM; plugins remain separate processes on the engine’s bus.

pub mod bindings;
mod callback_error;
pub mod error;
#[doc(hidden)]
pub mod executor;
#[cfg(unix)]
#[doc(hidden)]
pub mod executor_child;

pub mod log;
mod vm;

pub use error::LuaError;
