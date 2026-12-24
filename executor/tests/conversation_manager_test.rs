//! The library that keeps the conversations.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn facts() {
    lua_file::run("conversation-manager/domain_test.lua");
}

#[test]
fn manager_on_the_bus() {
    lua_file::run("conversation-manager/runtime_test.lua");
}

#[test]
fn notices_and_compaction() {
    lua_file::run("conversation-manager/compaction_state_test.lua");
}

#[test]
fn compaction_request_to_the_provider() {
    lua_file::run("conversation-manager/compaction_test.lua");
}

#[test]
fn what_a_killed_nefor_left_open() {
    lua_file::run("conversation-manager/left_open_test.lua");
}

#[test]
fn tool_results() {
    lua_file::run("conversation-manager/tool_results_test.lua");
}

#[test]
fn images() {
    lua_file::run("conversation-manager/images_test.lua");
}

#[test]
fn texts_past_the_bus() {
    lua_file::run("conversation-manager/private_text_test.lua");
}

#[test]
fn saved_positions() {
    lua_file::run("conversation-manager/saved_positions_test.lua");
}

#[test]
fn provider_history() {
    lua_file::run("conversation-manager/provider_history_test.lua");
}

#[test]
fn a_turn_written_down() {
    lua_file::run("conversation-manager/recorder_test.lua");
}
