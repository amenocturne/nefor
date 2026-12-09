//! Ordered bus and subprocess transports.

pub mod broker;
pub mod connection;
pub mod error;
pub mod runner;
pub mod transport;

pub use broker::Broker;
pub use error::BrokerError;
pub use nefor_protocol::spawn::{PluginRegistry, PluginSpec, SharedPluginRegistry, TerminalMode};
pub use runner::spawn_plugin;
