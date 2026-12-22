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
fn malformed_stock_feedback_fails_without_settling_self_calls_or_releasing_prompts() {
    check("stock_bad_feedback");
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

#[test]
fn provider_failure_preserves_terminal_metadata() {
    check("stock_failure");
}

#[test]
fn provider_interruption_fails_current_turn_and_releases_queued_prompt() {
    check("stock_interruption");
}

#[test]
fn explicit_cancellation_preserves_live_occurrence_and_reason() {
    check("stock_cancel");
}

#[test]
fn graceful_interrupt_preserves_completed_tool_before_inbox_resume() {
    check("stock_cancel_mixed_batch");
}

#[test]
fn options_after_a_queued_begin_apply_to_its_first_round() {
    check("queued_begin_options");
}

#[test]
fn empty_model_options_report_the_invalid_field_without_invoking() {
    check("stock_options");
}

#[test]
fn stock_returns_terminal_answers_without_repeating_streamed_facts_across_scoped_attempts() {
    check("stock_stream");
}

#[test]
fn provider_round_rejects_an_answer_that_disagrees_with_streamed_text() {
    check("round_stream_mismatch");
}

#[test]
fn discarded_attempt_drops_provisional_output_and_records_retry_and_usage_once() {
    check("stock_retry");
}

#[test]
fn stop_turn_can_target_a_queued_begin_without_interrupting_the_current_turn() {
    check("stop_queued");
}
