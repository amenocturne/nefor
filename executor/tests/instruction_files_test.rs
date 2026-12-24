//! `lua/libs/instruction-files`.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn what_an_agent_hears_of() {
    lua_file::run("instruction-files/discover_test.lua");
}
