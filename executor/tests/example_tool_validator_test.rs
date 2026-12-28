//! What the example agent makes of a shell command.

#[path = "support/lua_file.rs"]
mod lua_file;

#[test]
fn a_command_is_judged_by_da_and_a_question_reaches_the_chat() {
    lua_file::run("lua/libs/tool-validator/tests/command_test.lua");
}

/// Tests never download anything, so this one runs only when NEFOR_TEST_REAL_DA names
/// the released `da`, as in `just test full`.
#[test]
fn the_flags_of_the_example_mean_to_da_what_the_config_says() {
    if std::env::var_os("NEFOR_TEST_REAL_DA").is_none() {
        eprintln!("skipped: NEFOR_TEST_REAL_DA is not set");
        return;
    }
    lua_file::run("lua/libs/tool-validator/tests/released_classifier_test.lua");
}
