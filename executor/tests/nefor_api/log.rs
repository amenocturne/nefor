use mlua::Lua;
use nefor_lua_executor::lua::bindings::install_log;

fn setup() -> Lua {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    install_log(&lua, &nefor).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    lua
}

#[test]
fn log_info_with_fields_does_not_error() {
    let lua = setup();
    lua.load(
        r#"
        nefor.log.debug("debug msg")
        nefor.log.info("info msg", { user = "alice", count = 3 })
        nefor.log.warn("warn msg", { ok = true })
        nefor.log.error("error msg")
        "#,
    )
    .exec()
    .expect("all log calls should succeed");
}

#[test]
fn log_with_non_table_fields_errors() {
    let lua = setup();
    let err = lua
        .load(r#"nefor.log.info("msg", 123)"#)
        .exec()
        .expect_err("non-table fields should error");
    assert!(err.to_string().contains("must be a table or nil"));
}

#[test]
fn log_with_no_message_errors() {
    let lua = setup();
    let err = lua
        .load(r#"nefor.log.info()"#)
        .exec()
        .expect_err("missing message should error");
    assert!(err.to_string().contains("missing message"));
}
