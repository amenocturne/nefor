//! `lua/libs/tool`: how a tool is defined, offered and called.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn approval_policies() {
    lua_file::run("lua/libs/tool/tests/approval_test.lua");
}

#[test]
fn how_a_call_is_shown() {
    lua_file::run("lua/libs/tool/tests/display_test.lua");
}

#[test]
fn patterns_in_schemas() {
    lua_file::run("lua/libs/tool/tests/pattern_test.lua");
}

#[test]
fn schemas_and_arguments() {
    lua_file::run("lua/libs/tool/tests/schema_test.lua");
}

#[test]
fn definitions_and_calls() {
    lua_file::run("lua/libs/tool/tests/source_test.lua");
}
