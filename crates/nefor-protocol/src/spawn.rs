//! Plugin spawn configuration and registry.
//!
//! [`ProcessSpec`] names a process and describes how to start its subprocess.
//!
//! The runner spawns subprocesses with direct `Command::new(binary)` —
//! no shell, no env map, no cwd override, and no installation-layout
//! discovery. Plugins that need shell features wrap themselves in a
//! user-chosen wrapper script and expose that as their `command`.

use std::sync::{Arc, Mutex};

use crate::PluginName;

/// A single process launch config.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    /// Validated process name identifying this connection's observations and deliveries.
    pub name: crate::bus::ProcessName,
    /// Relationship between a subprocess and the engine's controlling terminal.
    pub terminal: TerminalMode,
    /// The subprocess to launch: `command[0]` with `command[1..]` as args.
    pub command: Vec<String>,
}

/// Relationship between a subprocess and the controlling terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TerminalMode {
    /// Isolate the plugin in its own process group without terminal foreground authority.
    #[default]
    Detached,
    /// Give the plugin's process group foreground authority for the controlling terminal.
    Foreground,
}

/// Failure modes from [`PluginRegistry::register`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegisterError {
    /// Another spec with the same name was already registered.
    #[error("plugin {0:?} is already registered")]
    DuplicateName(String),
    /// The command array was empty, leaving no binary to execute.
    #[error("plugin {name:?} has an empty command array")]
    EmptyCommand {
        /// The offending plugin name.
        name: String,
    },
    /// Foreground terminal authority is exclusive within one composition.
    #[error(
        "plugin {requested:?} cannot own the foreground terminal; plugin {owner:?} already owns it"
    )]
    ForegroundTerminalAlreadyOwned {
        /// The plugin which registered foreground authority first.
        owner: String,
        /// The later plugin whose registration was rejected.
        requested: String,
    },
}

/// In-memory list of plugin specs.
#[derive(Debug, Default)]
pub struct PluginRegistry {
    specs: Vec<ProcessSpec>,
    foreground_owner: Option<PluginName>,
}

/// Shared handle used by plugin registration before handing specs to the runner.
pub type SharedPluginRegistry = Arc<Mutex<PluginRegistry>>;

impl PluginRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a plugin. Rejects duplicate names and empty command arrays.
    pub fn register(&mut self, spec: ProcessSpec) -> Result<(), RegisterError> {
        if spec.command.is_empty() {
            return Err(RegisterError::EmptyCommand {
                name: spec.name.as_str().to_owned(),
            });
        }
        if self.specs.iter().any(|s| s.name == spec.name) {
            return Err(RegisterError::DuplicateName(spec.name.as_str().to_owned()));
        }
        if spec.terminal == TerminalMode::Foreground {
            if let Some(owner) = &self.foreground_owner {
                return Err(RegisterError::ForegroundTerminalAlreadyOwned {
                    owner: owner.as_str().to_owned(),
                    requested: spec.name.as_str().to_owned(),
                });
            }
            self.foreground_owner = Some(spec.name.clone());
        }
        self.specs.push(spec);
        Ok(())
    }

    /// All registered specs, in registration order.
    pub fn list(&self) -> &[ProcessSpec] {
        &self.specs
    }

    /// Look up a spec by name.
    pub fn find(&self, name: &str) -> Option<&ProcessSpec> {
        self.specs.iter().find(|s| s.name.as_str() == name)
    }

    /// Drain and return all registered specs (retains any recorded foreground owner).
    pub fn drain(&mut self) -> Vec<ProcessSpec> {
        std::mem::take(&mut self.specs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_spec(name: &str) -> ProcessSpec {
        ProcessSpec {
            name: PluginName::new(name).expect("valid"),
            terminal: TerminalMode::Detached,
            command: vec!["echo".into()],
        }
    }

    fn foreground_spec(name: &str) -> ProcessSpec {
        ProcessSpec {
            name: PluginName::new(name).expect("valid"),
            terminal: TerminalMode::Foreground,
            command: vec!["echo".into()],
        }
    }

    #[test]
    fn register_accepts_unique_names() {
        let mut r = PluginRegistry::new();
        r.register(cmd_spec("a")).unwrap();
        r.register(cmd_spec("b")).unwrap();
        assert_eq!(r.list().len(), 2);
    }

    #[test]
    fn register_rejects_duplicate() {
        let mut r = PluginRegistry::new();
        r.register(cmd_spec("a")).unwrap();
        let err = r.register(cmd_spec("a")).unwrap_err();
        assert_eq!(err, RegisterError::DuplicateName("a".into()));
    }

    #[test]
    fn register_rejects_empty_command() {
        let mut r = PluginRegistry::new();
        let empty = ProcessSpec {
            name: PluginName::new("p").expect("valid"),
            terminal: TerminalMode::Detached,
            command: vec![],
        };
        let err = r.register(empty).unwrap_err();
        assert_eq!(err, RegisterError::EmptyCommand { name: "p".into() });
    }

    #[test]
    fn register_rejects_a_second_foreground_terminal_owner() {
        let mut registry = PluginRegistry::new();
        registry.register(foreground_spec("first-ui")).unwrap();

        let error = registry.register(foreground_spec("second-ui")).unwrap_err();

        assert_eq!(
            error,
            RegisterError::ForegroundTerminalAlreadyOwned {
                owner: "first-ui".into(),
                requested: "second-ui".into(),
            }
        );
        assert_eq!(registry.list().len(), 1);
    }

    #[test]
    fn find_locates_spec() {
        let mut r = PluginRegistry::new();
        r.register(cmd_spec("a")).unwrap();
        assert!(r.find("a").is_some());
        assert!(r.find("b").is_none());
    }

    #[test]
    fn drain_empties_registry() {
        let mut r = PluginRegistry::new();
        r.register(cmd_spec("a")).unwrap();
        let drained = r.drain();
        assert_eq!(drained.len(), 1);
        assert!(r.list().is_empty());
    }
}
