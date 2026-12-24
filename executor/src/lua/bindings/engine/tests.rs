use super::*;
use std::sync::Mutex;

#[test]
fn publish_validates_the_whole_batch_and_returns_the_acknowledged_position() -> mlua::Result<()> {
    let lua = Lua::new();
    let engine = lua.create_table()?;
    let batches = Arc::new(Mutex::new(Vec::new()));
    let recorded = batches.clone();
    install_publish(&lua, &engine, move |_, entries| {
        recorded.lock().unwrap().push(entries);
        Ok(17)
    })?;
    lua.globals().set("engine", engine)?;
    lua.load(
        r#"
        local row = {ts = 'now', origin = 'step', payload = 'first'}
        local valid, err = engine.check_log_entry(row)
        assert(valid == true and err == nil)
        for _, bad in ipairs({false, {}, {ts = 'now', origin = 'step', payload = 42}}) do
            local ok, problem = engine.check_log_entry(bad)
            assert(ok == nil and problem.code == 'invalid_log_entry')
            assert(type(problem.message) == 'string' and #problem.message > 0)
            local position, failure = engine.publish({row, bad})
            assert(position == nil and failure.code == problem.code)
            assert(failure.message == problem.message)
        end
        local last, failure = engine.publish({row, {ts = 'now', origin = 'step', payload = 'last'}})
        assert(last == 17 and failure == nil)
        assert(engine.publish({}) == 17)
        "#,
    )
    .exec()?;
    let batches = batches.lock().unwrap();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].len(), 2);
    assert_eq!(batches[0][0].payload, "first");
    assert_eq!(batches[0][1].payload, "last");
    assert!(batches[1].is_empty());
    Ok(())
}

#[test]
fn publish_keeps_call_and_publisher_errors_loud() -> mlua::Result<()> {
    let lua = Lua::new();
    let engine = lua.create_table()?;
    install_publish(&lua, &engine, |_, _| Err(mlua::Error::runtime("bug")))?;
    lua.globals().set("engine", engine)?;
    assert!(lua.load("engine.publish(false)").exec().is_err());
    let sparse = lua.load("engine.publish({[2] = {}})").exec().unwrap_err();
    assert!(sparse.to_string().contains("dense array"));
    let error = lua.load("engine.publish({})").exec().unwrap_err();
    assert!(error.to_string().contains("bug"));
    Ok(())
}

#[test]
fn cwd_is_the_process_working_directory() {
    let lua = Lua::new();
    let engine = lua.create_table().unwrap();
    install_local_engine(&lua, &engine, std::env::current_exe).unwrap();
    let cwd: mlua::Function = engine.get("cwd").unwrap();
    assert_eq!(
        cwd.call::<String>(()).unwrap(),
        std::env::current_dir().unwrap().to_string_lossy()
    );
}
