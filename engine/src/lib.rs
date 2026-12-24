//! The engine broker and subprocess transports.

#[cfg(not(unix))]
compile_error!("the engine requires Unix");

pub mod bus;
pub mod error;
pub mod frame;
pub mod lag;
pub mod lines;
pub mod process;
pub mod protocol;
pub mod spawn;
pub mod transport;

pub use bus::Broker;
pub use error::BrokerError;
pub use process::spawn_process;
pub use spawn::ProcessSpec;
