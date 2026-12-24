//! The lead-workflow actor. `tests/lua/lead-workflow/harness.lua` plays those it
//! talks to.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn workspace() {
    lua_file::run("lead-workflow/workspace_test.lua");
}

#[test]
fn approval() {
    lua_file::run("lead-workflow/approval_test.lua");
}

#[test]
fn workflow() {
    lua_file::run("lead-workflow/workflow_test.lua");
}

#[test]
fn role() {
    lua_file::run("lead-workflow/role_test.lua");
}

#[test]
fn history() {
    lua_file::run("lead-workflow/history_test.lua");
}
