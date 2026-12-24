//! The example without a screen: what its answer and its events look like.

#[path = "../../../executor/tests/support/lua_file.rs"]
mod lua_file;

#[test]
fn example_agentic_cli_parser_tests() {
    lua_file::run("../../examples/nefor-agent/tests/cli/agentic_cli_test.lua");
}
