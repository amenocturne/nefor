//! Exercises the shipped Lua widgets without a terminal.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn nefor_tui_primitives() {
    lua_file::run("lua/libs/tui/tests/primitives_test.lua");
}
