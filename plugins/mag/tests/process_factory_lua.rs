//! The config actor that MAG sends commands to.

#[path = "support/config_lua.rs"]
mod config_lua;
use config_lua::harness;

#[test]
fn mag_actions_actor() {
    harness()
        .load(include_str!(
            "../../../examples/nefor-agent/tests/lua/nodes/mag_actions_test.lua"
        ))
        .set_name("mag_actions_test.lua")
        .exec()
        .unwrap();
}
