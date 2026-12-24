//! `lua/libs/read-only-tools`.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn skills_instruction_files_and_a_configs_own() {
    lua_file::run("read-only-tools/build_test.lua");
}
