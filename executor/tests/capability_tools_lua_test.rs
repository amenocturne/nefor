//! The file tools, the actions and the gate's actor, with programs that the
//! test plays.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn calls_reach_their_program_and_come_back() {
    lua_file::run("lua/libs/tool/tests/capability_tools_test.lua");
}
