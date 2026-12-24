//! The chat of the example config: what the person sees and what the keys do.

#[path = "../../../executor/tests/support/lua_file.rs"]
mod lua_file;

#[test]
fn transcript() {
    lua_file::run("chat/transcript_test.lua");
}

#[test]
fn input() {
    lua_file::run("chat/input_test.lua");
}

#[test]
fn choosing_a_model() {
    lua_file::run("chat/model_test.lua");
}

#[test]
fn status_line() {
    lua_file::run("chat/statusline_test.lua");
}

#[test]
fn workflows() {
    lua_file::run("chat/workflows_test.lua");
}

#[test]
fn notices() {
    lua_file::run("chat/notices_test.lua");
}
