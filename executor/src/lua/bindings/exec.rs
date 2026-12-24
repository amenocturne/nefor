//! Synchronous execution for Lua composition, including startup before the broker runs.

use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use mlua::{Lua, Table};

pub fn install_exec(lua: &Lua, engine: &Table) -> mlua::Result<()> {
    engine.set("exec", lua.create_function(exec)?)
}

fn exec(
    lua: &Lua,
    (argv, opts): (Vec<String>, Option<Table>),
) -> mlua::Result<(Option<Table>, Option<String>)> {
    let Some((program, args)) = argv
        .split_first()
        .filter(|(program, _)| !program.is_empty())
    else {
        return Err(mlua::Error::runtime(
            "nefor.engine.exec: argv must start with a non-empty program name",
        ));
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut stdin = None;
    let mut cwd = None;
    if let Some(opts) = opts {
        cwd = opts.get::<Option<String>>("cwd")?.map(PathBuf::from);
        if let Some(cwd) = &cwd {
            command.current_dir(cwd);
        }
        if let Some(env) = opts.get::<Option<Table>>("env")? {
            for pair in env.pairs::<String, String>() {
                let (key, value) = pair?;
                command.env(key, value);
            }
        }
        stdin = opts
            .get::<Option<mlua::String>>("stdin")?
            .map(|s| s.as_bytes().to_vec());
    }
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            // The system reports a missing folder in the same words as a missing program.
            let message = match cwd {
                Some(cwd)
                    if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
                        && !cwd.is_dir() =>
                {
                    format!("there is no folder {} to run it in", cwd.display())
                }
                _ => err.to_string(),
            };
            return Ok((None, Some(format!("spawn failed for {program}: {message}"))));
        }
    };
    let output = match (stdin, child.stdin.take()) {
        (Some(input), Some(mut pipe)) => {
            // Drain output while feeding stdin: either pipe may fill before the other is read.
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    // A child may exit without reading all its input. Report its own status.
                    let _ = pipe.write_all(&input);
                });
                child.wait_with_output()
            })
        }
        _ => child.wait_with_output(),
    };
    let output = match output {
        Ok(output) => output,
        Err(err) => {
            return Ok((
                None,
                Some(format!("could not collect output from {program}: {err}")),
            ))
        }
    };
    completed(lua, program, output)
}

fn completed(
    lua: &Lua,
    program: &str,
    output: Output,
) -> mlua::Result<(Option<Table>, Option<String>)> {
    let result = lua.create_table()?;
    result.set("code", output.status.code())?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        result.set("signal", output.status.signal())?;
    }
    result.set("stdout", lua.create_string(&output.stdout)?)?;
    result.set("stderr", lua.create_string(&output.stderr)?)?;
    let err = (!output.status.success()).then(|| {
        let mut message = match output.status.code() {
            Some(code) => format!("{program} exited {code}"),
            None => format!("{program} terminated ({})", output.status),
        };
        for stream in [&output.stderr, &output.stdout] {
            if !stream.is_empty() {
                message.push('\n');
                message.push_str(&String::from_utf8_lossy(stream));
            }
        }
        message
    });
    Ok((Some(result), err))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Lua {
        let lua = Lua::new();
        let engine = lua.create_table().unwrap();
        install_exec(&lua, &engine).unwrap();
        lua.globals().set("engine", engine).unwrap();
        lua
    }

    #[test]
    fn exec_success_and_nonzero_keep_status_and_output() {
        host().load(r#"
            local value, err = engine.exec { "/bin/sh", "-c", "printf 'hello %s' \"$1\"", "sh", "a b" }
            assert(value.code == 0 and value.stdout == "hello a b" and value.stderr == "" and err == nil)
            value, err = engine.exec { "/bin/sh", "-c", [[printf '\377'; printf failure >&2; exit 7]] }
            assert(value.code == 7 and value.stdout == "\255" and value.stderr == "failure")
            assert(err:find("exited 7", 1, true) and err:find("failure", 1, true))
        "#).exec().unwrap();
    }

    #[test]
    fn exec_spawn_failure_has_no_status_and_signal_is_not_an_exit_code() {
        host()
            .load(
                r#"
            local value, err = engine.exec { "/definitely-not-a-real-nefor-executable" }
            assert(value == nil and err:find("spawn failed", 1, true))
            value, err = engine.exec({ "/bin/sh" }, { cwd = "/no/folder" })
            assert(value == nil and err == "spawn failed for /bin/sh: there is no folder /no/folder to run it in", err)
            value, err = engine.exec { "/bin/sh", "-c", "kill -TERM $$" }
            assert(value.code == nil and value.signal == 15 and err ~= nil)
        "#,
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn exec_cwd_env_and_stdin_apply_only_to_the_child() {
        let lua = host();
        let cwd = std::env::current_dir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("child-only"), "from cwd").unwrap();
        lua.globals()
            .set("dir", dir.path().to_str().unwrap())
            .unwrap();
        lua.load(
            r#"
            local input = ("stdin\0\255"):rep(30000)
            local value, err = engine.exec({ "/bin/sh", "-c", [[
                cat child-only && printf '%s' "$NEFOR_EXEC_TEST" && cat
            ]] }, { cwd = dir, env = { NEFOR_EXEC_TEST = " and env\n" }, stdin = input })
            assert(err == nil and value.code == 0 and value.stderr == "")
            assert(value.stdout == "from cwd and env\n" .. input)
            value, err = engine.exec { "/bin/cat" }
            assert(value.code == 0 and value.stdout == "" and err == nil)
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(std::env::current_dir().unwrap(), cwd);
    }
}
