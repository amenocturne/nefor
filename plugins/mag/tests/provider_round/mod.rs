use std::path::Path;

fn check(case: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (_lua, cases) = crate::kernel::load_entry(
        &root.join("tests/provider_round/actor.lua"),
        &[
            root.join("../../examples/nefor-agent"),
            root.join("../../lua"),
        ],
        env!("CARGO_TARGET_TMPDIR").to_owned(),
    )
    .unwrap();
    let run = cases.get::<mlua::Function>(case).unwrap();
    run.call::<()>(()).unwrap();
}

#[test]
fn rejected_input_fact_prevents_invocation() {
    check("reject_input");
}

#[test]
fn rejected_invocation_fails_once() {
    check("reject_invoke");
}

#[test]
fn malformed_feedback_cannot_start_another_request() {
    check("bad_feedback");
}

#[test]
fn duplicate_firing_and_terminal_do_not_repeat_writes_or_results() {
    check("duplicate");
}

#[test]
fn interruption_detaches_before_late_completion() {
    check("interrupt");
}

#[test]
fn retirement_forgets_firings_and_detaches_old_attempts() {
    check("retire");
}

#[test]
fn final_round_steer_expires_on_success_and_failure() {
    check("final_steer");
}
