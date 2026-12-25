//! The chat of the example config: what the person sees and what the keys do.

#[path = "../../../executor/tests/support/lua_file.rs"]
mod lua_file;

fn run(file: &str) {
    lua_file::run(&format!("../../examples/nefor-agent/tests/chat/{file}"));
}

#[test]
fn transcript() {
    run("transcript_test.lua");
}

#[test]
fn entries() {
    run("entry_list_test.lua");
}

#[test]
fn long_sessions() {
    run("long_session_test.lua");
}

#[test]
fn input() {
    run("input_test.lua");
}

#[test]
fn choosing_a_model() {
    run("model_test.lua");
}

#[test]
fn status_line() {
    run("statusline_test.lua");
}

#[test]
fn workflows() {
    run("workflows_test.lua");
}

#[test]
fn notices() {
    run("notices_test.lua");
}
