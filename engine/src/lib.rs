//! The engine: it runs programs, carries their lines and orders the rows of one log.
//!
//! It starts one command, its client, and does what the client asks for over a
//! socket: [`protocol`] says what that is. In nefor the client is the Lua
//! executor, which runs a config.

#[cfg(not(unix))]
compile_error!("the engine requires Unix");

mod bus;
mod lag;
mod lines;
pub mod messages;
mod process;
pub mod protocol;

pub use bus::{run, serve};
