//! Private launch contract shared by the engine and the Lua executor.
//!
//! Both programs are started from the same build: they check the same build
//! revision, parse the same private argv, refuse the same executable
//! identities and log to the same destination.

pub mod identity;
pub mod launch;
pub mod log;
pub mod version;
