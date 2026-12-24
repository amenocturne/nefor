//! Process spawn configuration.
//!
//! [`ProcessSpec`] names a process and describes how to start its subprocess.
//!
//! The runner spawns subprocesses with direct `Command::new(binary)` —
//! no shell, no env map, no cwd override, and no installation-layout
//! discovery. Plugins that need shell features wrap themselves in a
//! user-chosen wrapper script and expose that as their `command`.

use crate::protocol::ProcessName;

/// A single process launch config.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    /// Validated process name identifying this connection's observations and deliveries.
    pub name: ProcessName,
    /// The subprocess to launch: `command[0]` with `command[1..]` as args.
    pub command: Vec<String>,
}
