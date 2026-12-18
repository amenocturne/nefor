//! Exercise the config actors MAG sends model and effect steps to.

#[path = "support/config_lua.rs"]
mod config_lua;
use config_lua::harness;

#[test]
fn mag_model_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_model_test.lua"))
        .set_name("mag_model_test.lua")
        .exec()
        .unwrap();
}

#[test]
fn mag_actions_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_actions_test.lua"))
        .set_name("mag_actions_test.lua")
        .exec()
        .unwrap();
}
