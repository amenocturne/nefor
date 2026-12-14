//! Bus control frames for engine clients and separate NCP codecs for applications.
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

// The executor encodes event_log entries as strings for the bus.
#[doc(hidden)]
pub mod event_log;
#[doc(hidden)]
pub mod frame;
#[doc(hidden)]
pub mod lag;
#[doc(hidden)]
pub mod spawn;
