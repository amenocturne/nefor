//! The lead's loop, and the texts it gives the lead about workflows.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn workflow() {
    lua_file::run("agentic-loop/workflow_test.lua");
}

#[test]
fn every_request_ends_once() {
    lua_file::run("agentic-loop/request_ends_test.lua");
}

#[test]
fn deferred_mag_result_text() {
    lua_file::run("nefor/mag_result_text_test.lua");
}

#[test]
fn typed_turn() {
    lua_file::run("agentic-loop/typed_turn_test.lua");
}
