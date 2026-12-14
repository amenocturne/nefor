//! Private launch arguments for the wrapper and executor, build identity and logging.
//!
//! Both programs are started from the same build: they check the same build
//! revision, parse the same private argv, refuse the same executable
//! identities and log to the same destination.

pub mod identity;
pub mod launch;
pub mod log;
pub mod version;
