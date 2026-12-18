//! Bus control frames for engine clients.

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod newtypes;

pub use newtypes::{PluginName, PluginNameError, Timestamp, TimestampParseError};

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
