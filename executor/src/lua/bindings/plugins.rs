//! `nefor.plugins.spawn` starts a subprocess through the engine.
//!
//! The command is an argument array, not a shell command; use a wrapper script
//! for shell expansion, environment changes, or a working directory.

use crate::newtypes::PluginName;
use mlua::{Lua, Table, Value};
use nefor::bus::{control::ProcessName, ProcessSpec, TerminalMode};

fn parse_spawn(opts: Table) -> mlua::Result<ProcessSpec> {
    // Give unsupported spawn options a specific replacement instead of a generic field error.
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

    Ok(ProcessSpec {
        name: ProcessName::new(name.as_str()).map_err(mlua::Error::external)?,
        terminal,
        command,
    })
}

pub(crate) fn install_remote_plugins(
    lua: &Lua,
    nefor: &Table,
    register: impl Fn(ProcessName, Vec<String>, TerminalMode) -> mlua::Result<()> + Send + 'static,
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
    use std::sync::{Arc, Mutex};

    fn setup() -> (Lua, Arc<Mutex<Vec<ProcessSpec>>>) {
        let lua = Lua::new();
        let specs = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&specs);
        let nefor = lua.create_table().unwrap();
        install_remote_plugins(&lua, &nefor, move |name, command, terminal| {
            recorded.lock().unwrap().push(ProcessSpec {
                name,
                command,
                terminal,
            });
            Ok(())
        })
        .unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        (lua, specs)
    }

    #[test]
    fn spawn_registers_minimal_plugin() {
        let (lua, plugins) = setup();
        lua.load(r#"nefor.plugins.spawn { name = "demo", command = { "demo-bin" } }"#)
            .exec()
            .expect("ok");
        let specs = plugins.lock().unwrap();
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
        let specs = plugins.lock().unwrap();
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
        assert_eq!(guard[0].terminal, TerminalMode::Foreground);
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
