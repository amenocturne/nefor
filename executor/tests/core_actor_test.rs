//! Tests for core actors.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn core_actor_tests() {
    lua_file::run("lua/core/tests/actor_test.lua");
}

#[test]
fn listen_collects_the_whole_prefix_before_live_delivery() {
    lua_file::run("lua/core/tests/listen_test.lua");
}
