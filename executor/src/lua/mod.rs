//! The executor hosts the composition VM; plugins remain separate processes on the engine’s bus.

pub mod bindings;
mod callback_error;
pub mod error;
#[cfg(unix)]
#[doc(hidden)]
pub mod executor_child;
#[doc(hidden)]
pub mod owner;

mod config;
pub mod log;

pub use error::LuaError;
