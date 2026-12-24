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
