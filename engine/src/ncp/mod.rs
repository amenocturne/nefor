//! NCP — engine side of the Nefor Composition Protocol (spec v0.1).
//!
//! Post-Slice-2-I3 the engine is protocol-agnostic string routing:
//!
//! - **Runner** (`runner`) — spawns the Lua-declared command with
//!   `Command::new(binary).args(...)` and bridges stdio. No shell, no env map,
//!   and no installation-layout discovery. Exposes a
//!   [`Transport`](transport::Transport) to the broker.
//! - **Broker** (`broker`) — stamps inbound lines, appends published entries to
//!   its in-memory dispatch log, drives embedded dispatch or the detached
//!   executor exchange, and routes
//!   outbound deliveries to connection writers. It owns no session ID or
//!   persistent session log and leaves ordinary envelope parsing, system-message
//!   dispatch, and replay-on-attach to Lua composition. Owned executor append
//!   correlation is the private exception.
//!
//! # Submodules
//!
//! - [`broker`] — broker state, step invocation loop, public API.
//! - [`connection`] — a single plugin connection: send queue, read loop.
//! - [`transport`] — `AsyncRead` / `AsyncWrite` traits and the stdio
//!   implementation.
//! - [`runner`] — subprocess spawner (binary + args → `Transport`).
//! - [`spawn`] — [`PluginSpec`] + [`PluginRegistry`] (populated from Lua
//!   `nefor.plugins.spawn`).
//! - [`error`] — engine-side error enum.

pub mod broker;
#[cfg(all(unix, feature = "private-broker"))]
mod classifier;
pub mod connection;
#[cfg(feature = "embedded-lua")]
mod embedded_lua;
pub mod error;
pub mod executor_append;
pub(crate) mod executor_boot;
pub(crate) mod executor_classifier;
pub(crate) mod executor_delivery;
mod executor_membership;
pub(crate) mod executor_replay;
pub(crate) mod executor_shutdown;
// The executor side of the stdio exchange; the broker never drives it.
#[cfg(feature = "embedded-lua")]
pub mod executor_stdio;
#[cfg(unix)]
#[doc(hidden)]
pub mod private_broker;
pub mod runner;
pub mod spawn;
pub mod transport;

pub use broker::{Broker, BrokerOps, BrokerShared};
pub use error::BrokerError;
pub use runner::spawn_plugin;
pub use spawn::{PluginKind, PluginRegistry, PluginSpec, SharedPluginRegistry, TerminalMode};
