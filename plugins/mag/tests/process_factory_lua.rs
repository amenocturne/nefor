//! The config actor that MAG sends commands and worktrees to.

#[path = "support/config_lua.rs"]
mod config_lua;
use config_lua::harness;

#[test]
fn mag_actions_actor() {
    harness()
        .load(include_str!("../../../tests/lua/mag_actions_test.lua"))
        .set_name("mag_actions_test.lua")
        .exec()
        .unwrap();
}
