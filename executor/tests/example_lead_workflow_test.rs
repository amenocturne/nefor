//! The lead-workflow actor. `lua/libs/lead-workflow/tests/harness.lua` plays those it
//! talks to.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn workspace() {
    lua_file::run("lua/libs/lead-workflow/tests/workspace_test.lua");
}

#[test]
fn approval() {
    lua_file::run("lua/libs/lead-workflow/tests/approval_test.lua");
}

#[test]
fn workflow() {
    lua_file::run("lua/libs/lead-workflow/tests/workflow_test.lua");
}

#[test]
fn history() {
    lua_file::run("lua/libs/lead-workflow/tests/history_test.lua");
}
