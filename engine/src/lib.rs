//! The engine broker and subprocess transports.

#[cfg(not(unix))]
compile_error!("the engine requires Unix");

pub mod bus;
