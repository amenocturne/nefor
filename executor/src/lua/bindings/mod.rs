//! Install the `nefor.*` API used by the composition in an executor-owned Lua VM.

pub mod bus;
pub mod engine;
mod exec;
pub mod fs;
pub mod json;
pub mod log;
pub mod process;
pub(super) mod spawn;
mod unix_lines;

pub use engine::{CooperativeTasks, SendTarget};
pub use exec::install_exec;
pub use fs::install_fs;
pub use json::install_json;
pub use log::install_log;
pub use process::install_process;
