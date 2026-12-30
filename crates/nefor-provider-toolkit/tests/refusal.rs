use nefor_provider_toolkit::refusal::{
    is_transient_error, is_transient_status, refused_by_model, signals_terminal_quota_denial,
    snippet,
};
use serde_json::json;

#[test]
fn only_rate_limits_and_server_failures_are_transient() {
    for status in [429, 500, 502, 503, 504, 599] {
        assert!(is_transient_status(status), "{status}");
    }
    for status in [200, 400, 401, 600] {
        assert!(!is_transient_status(status), "{status}");
    }
}

#[test]
fn terminal_quota_denial_is_distinct_from_transient_retries() {
    for body in [
        r#"{"error":{"type":"insufficient_quota"}}"#,
        r#"{"error":"Your budget has been exhausted"}"#,
        r#"{"error":"Credit balance depleted"}"#,
        r#"{"error":"Insufficient balance"}"#,
        r#"{"error":"Billing hard limit reached"}"#,
        r#"{"error":"Payment required"}"#,
        r#"{"code":"billing_hard_limit"}"#,
    ] {
        assert!(
            signals_terminal_quota_denial(429, body),
            "expected terminal denial for {body}"
        );
        assert!(
            !signals_terminal_quota_denial(500, body),
            "5xx must remain retriable for {body}"
        );
    }
    assert!(!signals_terminal_quota_denial(
        429,
        r#"{"error":"rate limited"}"#
    ));
}

#[test]
fn an_error_inside_an_answer_can_be_transient() {
    for (error, transient) in [
        (
            json!({"code": 502, "message": "Provider disconnected"}),
            true,
        ),
        (json!({"code": 429, "message": "slow down"}), true),
        (
            json!({"code": 429, "message": "Insufficient balance"}),
            false,
        ),
        (json!({"code": 400, "message": "context too long"}), false),
        (json!({"code": "server_is_overloaded"}), true),
        (json!({"code": "server_error"}), true),
        (json!({"message": "Please try again later."}), true),
        (json!({"code": "insufficient_quota"}), false),
        (
            json!({"message": "the runner crashed", "code": null}),
            false,
        ),
    ] {
        assert_eq!(is_transient_error(&error), transient, "{error}");
    }
}

#[test]
fn a_model_can_refuse_tools_thinking_or_an_effort() {
    for (body, code) in [
        (
            r#"{"error":{"message":"\"small\" Does Not support tools"}}"#,
            Some("tools_unsupported"),
        ),
        (
            r#"{"error":{"message":"\"small\" does not support thinking"}}"#,
            Some("thinking_unsupported"),
        ),
        (
            "Unsupported parameter: 'reasoning.effort' is not supported with this model.",
            Some("thinking_unsupported"),
        ),
        (
            "Unrecognized request argument supplied: reasoning_effort",
            Some("thinking_unsupported"),
        ),
        (
            r#"{"message":"Unsupported value: 'none'","param":"reasoning.effort"}"#,
            Some("effort_unsupported"),
        ),
        (
            r#"{"message":"Unsupported value: 'high'","param":"text.verbosity"}"#,
            None,
        ),
        ("the context is too long", None),
    ] {
        assert_eq!(refused_by_model(400, body), code, "{body}");
        assert_eq!(refused_by_model(500, body), None, "{body}");
    }
}

/// Cut inside a character, a string panics, and that ends the process.
#[test]
fn snippet_cuts_between_characters() {
    let text = format!("a{}", "ж".repeat(150));
    assert_eq!(snippet(&text), format!("a{}…", "ж".repeat(99)));
}
