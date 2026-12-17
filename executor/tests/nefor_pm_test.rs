use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::process::Command;

use mlua::{Function, Lua, Value};

fn io_value(result: io::Result<Value>) -> mlua::Result<(Value, Option<String>)> {
    Ok(match result {
        Ok(value) => (value, None),
        Err(err) => (Value::Nil, Some(err.to_string())),
    })
}

#[test]
fn installs_from_local_git_repositories_and_directories() -> mlua::Result<()> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    fs::create_dir_all(repo.join("tmp")).unwrap();
    let temp = tempfile::tempdir_in(repo.join("tmp")).unwrap();
    let scratch = temp.path().canonicalize().unwrap();
    let lua = Lua::new();
    let host = lua.create_table()?;
    let command_home = scratch.clone();
    host.set(
        "run",
        lua.create_function(move |lua, (argv, cwd): (Vec<String>, Option<String>)| {
            let mut command = Command::new(&argv[0]);
            command
                .args(&argv[1..])
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &command_home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("LC_ALL", "C");
            if let Some(cwd) = cwd {
                command.current_dir(cwd);
            }
            match command.output() {
                Ok(output) => {
                    let result = lua.create_table()?;
                    result.set("code", output.status.code())?;
                    result.set("stdout", String::from_utf8_lossy(&output.stdout).as_ref())?;
                    result.set("stderr", String::from_utf8_lossy(&output.stderr).as_ref())?;
                    Ok((Value::Table(result), None))
                }
                Err(err) => io_value(Err(err)),
            }
        })?,
    )?;
    let fs = lua.create_table()?;
    fs.set(
        "kind",
        lua.create_function(|lua, path: String| {
            let kind = match fs::metadata(path) {
                Ok(meta) if meta.is_dir() => "directory",
                Ok(_) => "other",
                Err(err) if err.kind() == ErrorKind::NotFound => "missing",
                Err(err) => return io_value(Err(err)),
            };
            io_value(Ok(Value::String(lua.create_string(kind)?)))
        })?,
    )?;
    fs.set(
        "stage",
        lua.create_function(|lua, parent: String| {
            let stage = fs::create_dir_all(&parent).and_then(|()| {
                tempfile::Builder::new()
                    .prefix(".install-")
                    .tempdir_in(parent)
            });
            match stage {
                Ok(dir) => io_value(Ok(Value::String(
                    lua.create_string(dir.keep().to_str().unwrap())?,
                ))),
                Err(err) => io_value(Err(err)),
            }
        })?,
    )?;
    fs.set(
        "rename",
        lua.create_function(|_, (from, to): (String, String)| {
            io_value(fs::rename(from, to).map(|()| Value::Boolean(true)))
        })?,
    )?;
    fs.set(
        "remove_tree",
        lua.create_function(|_, path: String| {
            io_value(fs::remove_dir_all(path).map(|()| Value::Boolean(true)))
        })?,
    )?;
    host.set("fs", fs)?;
    let load: Function = lua
        .load(include_str!("../../lua/nefor-pm/init.lua"))
        .set_name("lua/nefor-pm/init.lua")
        .eval()?;
    let test: Function = lua
        .load(include_str!("../../lua/nefor-pm/test.lua"))
        .set_name("lua/nefor-pm/test.lua")
        .eval()?;
    test.call::<()>((load, host, scratch.to_str().unwrap()))
}
