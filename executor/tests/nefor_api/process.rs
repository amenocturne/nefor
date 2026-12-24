use mlua::Lua;
use nefor_lua_executor::lua::bindings::process::{
    install_process, invoke_runtime_callback, RuntimeCallbackReceiver,
};
use std::time::Duration;
use tokio::sync::mpsc;

fn setup() -> (Lua, RuntimeCallbackReceiver) {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    let (callback_tx, callback_rx) = mpsc::unbounded_channel();
    install_process(&lua, &nefor, callback_tx).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    (lua, callback_rx)
}

#[tokio::test]
async fn timer_cancellation_suppresses_queued_owner_callback() {
    let (lua, mut callbacks) = setup();
    lua.load("called = 0; cancel = nefor.process.after(1, function() called = called + 1 end)")
        .exec()
        .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
        .await
        .unwrap()
        .unwrap();
    lua.load("cancel(); nefor.process.after(1, function() called = called + 1 end)")
        .exec()
        .unwrap();
    invoke_runtime_callback(&lua, first);
    assert_eq!(lua.globals().get::<u32>("called").unwrap(), 0);
    let second = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
        .await
        .unwrap()
        .unwrap();
    invoke_runtime_callback(&lua, second);
    assert_eq!(lua.globals().get::<u32>("called").unwrap(), 1);
}
