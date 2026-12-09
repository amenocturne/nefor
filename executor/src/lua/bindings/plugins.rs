//! `nefor.plugins.spawn` — register a plugin to be spawned.
//!
//! The engine knows which plugin binaries to launch from the shared
//! [`PluginRegistry`]. `init.lua` fills that registry via this binding;
//! the actual spawn happens after `init.lua` returns, when the engine
//! enters its run phase (see the engine's `ncp::runner`).
//!
//! A spawn entry declares a `name` and a `command`: an array of strings,
//! the OS subprocess to launch and broker.
//!
//! ```lua
//! nefor.plugins.spawn {
//!   name    = "mock-plugin",
//!   command = { "./target/release/mock-plugin", "--script", "scenarios/cc-like.lua" },
//! }
//! ```
//!
//! Plugins that need shell features, env variables, or a custom working
//! directory wrap themselves in a user-chosen wrapper script and expose
//! that as their `command`. See `docs/plugin-authoring.md`.

use mlua::{Lua, Table, Value};
use nefor_protocol::PluginName;

use nefor_protocol::spawn::{PluginSpec, SharedPluginRegistry, TerminalMode};

/// Install `nefor.plugins.spawn` onto `nefor_tbl`.
pub fn install_plugins(
    lua: &Lua,
    nefor_tbl: &Table,
    plugins: SharedPluginRegistry,
) -> mlua::Result<()> {
    let tbl = lua.create_table()?;
    let spawn_fn = lua.create_function(move |_, opts: Table| {
        let spec = parse_spawn(opts)?;
        let mut guard = match plugins.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .register(spec)
            .map_err(|e| mlua::Error::runtime(e.to_string()))
    })?;
    tbl.set("spawn", spawn_fn)?;

    nefor_tbl.set("plugins", tbl)?;
    Ok(())
}

fn parse_spawn(opts: Table) -> mlua::Result<PluginSpec> {
    // Reject the fields that were removed in the runner-broker split
    // with a specific, actionable error message. Better than a
    // generic "unknown field" — we can tell users exactly what to do
    // instead.
    for removed in ["args", "env", "cwd"] {
        let v: Value = opts.get(removed)?;
        if !matches!(v, Value::Nil) {
            let hint = match removed {
                "args" => "put args inside the command array, e.g. command = { binary, \"--flag\", \"value\" }",
                "env" => "set env vars in a wrapper script and invoke that script as the command",
                "cwd" => "plugin commands inherit the engine working directory; use a wrapper script if you need a different one",
                // Safety: the `for` loop iterates a fixed 3-element array;
                // every element is handled by the branches above.
                _ => unreachable!(),
            };
            return Err(mlua::Error::runtime(format!(
                "nefor.plugins.spawn: unknown field '{removed}'; {hint}"
            )));
        }
    }

    let name_raw: String = match opts.get::<Value>("name")? {
        Value::String(s) => s.to_str()?.to_owned(),
        Value::Nil => {
            return Err(mlua::Error::runtime(
                "nefor.plugins.spawn: 'name' is required",
            ));
        }
        other => {
            return Err(mlua::Error::runtime(format!(
                "nefor.plugins.spawn: 'name' must be a string (got {})",
                other.type_name(),
            )));
        }
    };
    let name = PluginName::new(name_raw)
        .map_err(|e| mlua::Error::runtime(format!("nefor.plugins.spawn: {e}")))?;

    let command: Vec<String> = match opts.get::<Value>("command")? {
        Value::Table(t) => {
            let mut out = Vec::new();
            for pair in t.pairs::<i64, Value>() {
                let (_idx, v) = pair?;
                match v {
                    Value::String(s) => out.push(s.to_str()?.to_owned()),
                    other => {
                        return Err(mlua::Error::runtime(format!(
                            "nefor.plugins.spawn: 'command' entries must be strings (got {})",
                            other.type_name(),
                        )));
                    }
                }
            }
            if out.is_empty() {
                return Err(mlua::Error::runtime(
                    "nefor.plugins.spawn: 'command' must be a non-empty array of strings",
                ));
            }
            if out.iter().any(String::is_empty) {
                return Err(mlua::Error::runtime(
                    "nefor.plugins.spawn: 'command' entries must be non-empty strings",
                ));
            }
            out
        }
        Value::Nil => {
            return Err(mlua::Error::runtime(
                "nefor.plugins.spawn: 'command' is required",
            ));
        }
        other => {
            return Err(mlua::Error::runtime(format!(
                "nefor.plugins.spawn: 'command' must be an array of strings (got {})",
                other.type_name(),
            )));
        }
    };

    let terminal = match opts.get::<Value>("terminal")? {
        Value::Nil => TerminalMode::Detached,
        Value::String(value) if value.to_str()?.as_ref() == "foreground" => {
            TerminalMode::Foreground
        }
        Value::String(_) => {
            return Err(mlua::Error::runtime(
                "nefor.plugins.spawn: 'terminal' must be 'foreground' when provided",
            ));
        }
        other => {
            return Err(mlua::Error::runtime(format!(
                "nefor.plugins.spawn: 'terminal' must be a string (got {})",
                other.type_name(),
            )));
        }
    };

    Ok(PluginSpec {
        name,
        terminal,
        command,
    })
}

pub(crate) fn install_remote_plugins(
    lua: &Lua,
    nefor: &Table,
    register: impl Fn(PluginName, Vec<String>, TerminalMode) -> mlua::Result<()> + Send + 'static,
) -> mlua::Result<()> {
    let plugins = lua.create_table()?;
    plugins.set(
        "spawn",
        lua.create_function(move |_, opts: Table| {
            let spec = parse_spawn(opts)?;
            register(spec.name, spec.command, spec.terminal)
        })?,
    )?;
    nefor.set("plugins", plugins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nefor_protocol::spawn::PluginRegistry;
    use std::sync::{Arc, Mutex};

    fn setup() -> (Lua, SharedPluginRegistry) {
        let lua = Lua::new();
        let plugins: SharedPluginRegistry = Arc::new(Mutex::new(PluginRegistry::new()));
        let nefor = lua.create_table().unwrap();
        install_plugins(&lua, &nefor, Arc::clone(&plugins)).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        (lua, plugins)
    }

    #[test]
    fn spawn_registers_minimal_plugin() {
        let (lua, plugins) = setup();
        lua.load(r#"nefor.plugins.spawn { name = "demo", command = { "demo-bin" } }"#)
            .exec()
            .expect("ok");
        let guard = plugins.lock().unwrap();
        let specs = guard.list();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name.as_str(), "demo");
        assert_eq!(specs[0].command, ["demo-bin".to_string()]);
    }

    #[test]
    fn spawn_registers_with_multi_element_command() {
        let (lua, plugins) = setup();
        lua.load(
            r#"nefor.plugins.spawn {
                name = "p",
                command = { "bin", "--flag", "x" },
            }"#,
        )
        .exec()
        .expect("ok");
        let guard = plugins.lock().unwrap();
        let specs = guard.list();
        assert_eq!(specs.len(), 1);
        assert_eq!(
            specs[0].command,
            ["bin".to_string(), "--flag".to_string(), "x".to_string()]
        );
    }

    #[test]
    fn spawn_registers_explicit_terminal_foreground_capability() {
        let (lua, plugins) = setup();
        lua.load(
            r#"nefor.plugins.spawn {
                name = "terminal-ui",
                command = { "ui-bin" },
                terminal = "foreground",
            }"#,
        )
        .exec()
        .expect("ok");
        let guard = plugins.lock().unwrap();
        assert_eq!(guard.list()[0].terminal, TerminalMode::Foreground);
    }

    #[test]
    fn spawn_rejects_a_second_foreground_terminal_owner() {
        let (lua, plugins) = setup();
        let error = lua
            .load(
                r#"
                nefor.plugins.spawn {
                    name = "first-ui",
                    command = { "first-ui" },
                    terminal = "foreground",
                }
                nefor.plugins.spawn {
                    name = "second-ui",
                    command = { "second-ui" },
                    terminal = "foreground",
                }
                "#,
            )
            .exec()
            .expect_err("second foreground owner must be rejected");

        let message = error.to_string();
        assert!(
            message.contains("first-ui"),
            "owner missing from: {message}"
        );
        assert!(
            message.contains("second-ui"),
            "requester missing from: {message}"
        );
        assert_eq!(plugins.lock().unwrap().list().len(), 1);
    }

    #[test]
    fn spawn_rejects_missing_name() {
        let (lua, _) = setup();
        let err = lua
            .load(r#"nefor.plugins.spawn { command = { "x" } }"#)
            .exec()
            .expect_err("missing name");
        assert!(err.to_string().contains("name"));
    }

    #[test]
    fn spawn_requires_a_command() {
        let (lua, _) = setup();
        let err = lua
            .load(r#"nefor.plugins.spawn { name = "p" }"#)
            .exec()
            .expect_err("must error");
        assert!(err.to_string().contains("'command' is required"));
    }

    #[test]
    fn spawn_rejects_empty_command_array() {
        let (lua, _) = setup();
        let err = lua
            .load(r#"nefor.plugins.spawn { name = "p", command = {} }"#)
            .exec()
            .expect_err("empty command");
        assert!(err.to_string().contains("command"));
    }

    #[test]
    fn spawn_rejects_reserved_name() {
        let (lua, _) = setup();
        let err = lua
            .load(r#"nefor.plugins.spawn { name = "engine", command = { "x" } }"#)
            .exec()
            .expect_err("reserved");
        assert!(err.to_string().contains("engine"));
    }

    #[test]
    fn spawn_rejects_duplicate_name() {
        let (lua, _) = setup();
        lua.load(r#"nefor.plugins.spawn { name = "p", command = { "a" } }"#)
            .exec()
            .expect("first ok");
        let err = lua
            .load(r#"nefor.plugins.spawn { name = "p", command = { "b" } }"#)
            .exec()
            .expect_err("dup");
        assert!(err.to_string().contains("already registered"));
    }

    #[test]
    fn spawn_rejects_removed_args_field() {
        let (lua, _) = setup();
        let err = lua
            .load(
                r#"nefor.plugins.spawn {
                    name = "p",
                    command = { "bin" },
                    args = { "--flag" },
                }"#,
            )
            .exec()
            .expect_err("args field removed");
        let msg = err.to_string();
        assert!(msg.contains("args"), "message should name the field: {msg}");
    }

    #[test]
    fn spawn_rejects_removed_env_field() {
        let (lua, _) = setup();
        let err = lua
            .load(
                r#"nefor.plugins.spawn {
                    name = "p",
                    command = { "bin" },
                    env = { K = "V" },
                }"#,
            )
            .exec()
            .expect_err("env field removed");
        assert!(err.to_string().contains("env"));
    }

    #[test]
    fn spawn_rejects_removed_cwd_field() {
        let (lua, _) = setup();
        let err = lua
            .load(
                r#"nefor.plugins.spawn {
                    name = "p",
                    command = { "bin" },
                    cwd = "/tmp",
                }"#,
            )
            .exec()
            .expect_err("cwd field removed");
        assert!(err.to_string().contains("cwd"));
    }
}
