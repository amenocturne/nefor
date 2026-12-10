//! NCP wire types and codec shared by the engine and its clients.
//!
//! [`Envelope::to_line`] and [`PluginOutgoing::to_line`] encode compact JSON
//! with stable key order. The caller adds newline framing.
//!
//! See the [protocol documentation](https://github.com/amenocturne/nefor/blob/main/docs/protocol.md).

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod envelope;
mod newtypes;
mod parse;
mod system;

pub use envelope::{Body, Envelope, MessageKind, PluginOutgoing};
pub use newtypes::{PluginName, PluginNameError, Timestamp, TimestampParseError};
pub use parse::{InvalidBodyReason, InvalidReadyReason, ParseError, SystemBodyKind};
pub use system::{ErrorCode, Offending, SystemBody};

pub mod bus;

// Shared by the engine and its bus clients: line framing, log entries, lag
// reporting and plugin spawn specs.
#[doc(hidden)]
pub mod event_log;
#[doc(hidden)]
pub mod frame;
#[doc(hidden)]
pub mod lag;
#[doc(hidden)]
pub mod spawn;
