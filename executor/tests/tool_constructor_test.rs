//! `lua/libs/tool`: how a tool is defined, offered and called.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn approval_policies() {
    lua_file::run("tool/approval_test.lua");
}

#[test]
fn how_a_call_is_shown() {
    lua_file::run("tool/display_test.lua");
}

#[test]
fn patterns_in_schemas() {
    lua_file::run("tool/pattern_test.lua");
}

#[test]
fn schemas_and_arguments() {
    lua_file::run("tool/schema_test.lua");
}

#[test]
fn definitions_and_calls() {
    lua_file::run("tool/source_test.lua");
}
