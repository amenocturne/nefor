//! Libraries of `lua/libs` whose tests need nothing but a Lua state.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn waiting_until_every_program_is_there() {
    lua_file::run("startup_readiness_test.lua");
}

#[test]
fn a_prompt_says_how_much_of_a_result_is_shown() {
    lua_file::run("model_context_test.lua");
}

#[test]
fn a_provider_counts_what_its_accounts_have_used() {
    lua_file::run("provider_accounts_test.lua");
}

#[test]
fn a_provider_request_carries_one_history_and_its_media_once_after_rewind() {
    lua_file::run("provider_wire_test.lua");
}

#[test]
fn everybody_who_reads_the_bus_has_the_same_conversation() {
    lua_file::run("conversation_history_test.lua");
}
