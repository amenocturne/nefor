//! Message handling and values shared by actors.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn message_type_constructor_and_keyed_receiver() {
    lua_file::run("lua/nefor/tests/message_type_test.lua");
}

#[test]
fn typed_actor_dispatch_over_core_runtime() {
    lua_file::run("lua/nefor/tests/actor_test.lua");
}

#[test]
fn utf8_prefix_cuts_on_character_boundaries() {
    lua_file::run("lua/nefor/tests/utf8_prefix_test.lua");
}

#[test]
fn report_a_workflow_that_ended_after_the_call() {
    lua_file::run("lua/nefor/tests/mag_result_text_test.lua");
}
