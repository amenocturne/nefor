//! Exercise the embedded shell factory and the config process actor with JSON transport.

#[path = "support/config_lua.rs"]
mod config_lua;
use config_lua::harness;

#[test]
fn mag_kernel_process_factories() {
    harness()
        .load(include_str!(
            "../../../tests/lua/mag-kernel/process_test.lua"
        ))
        .set_name("process_test.lua")
        .exec()
        .unwrap();
}

#[test]
fn mag_model_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_model_test.lua"))
        .set_name("mag_model_test.lua")
        .exec()
        .unwrap();
}

#[test]
fn mag_process_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_process_test.lua"))
        .set_name("mag_process_test.lua")
        .exec()
        .unwrap();
}
