//! Log rows and names the Lua executor shares with its tests.

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod newtypes;

pub use newtypes::{PluginName, PluginNameError, Timestamp, TimestampParseError};

// The executor encodes event_log entries as strings for the bus.
#[doc(hidden)]
pub mod event_log;
