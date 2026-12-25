//! What a service means when it answers with an error.

use serde_json::Value;

/// Whether the same request can succeed later. A 429 can also say that the
/// account is used up: see [`signals_terminal_quota_denial`].
pub fn is_transient_status(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

/// Whether a 429 says that the account has nothing left, which waiting won't change.
pub fn signals_terminal_quota_denial(status: u16, body: &str) -> bool {
    if status != 429 {
        return false;
    }
    let normalized = body.to_ascii_lowercase();
    let names_account_resource = ["quota", "credit", "balance", "budget"]
        .iter()
        .any(|resource| normalized.contains(resource));
    let names_terminal_state = ["exhausted", "depleted", "insufficient"]
        .iter()
        .any(|state| normalized.contains(state));

    (names_account_resource && names_terminal_state)
        || normalized.contains("billing_hard_limit")
        || normalized.contains("billing hard limit")
        || normalized.contains("payment required")
}

/// Whether the same request can succeed after this error, which the service sent in place of
/// the rest of an answer. Its `code` is a name, or a status as if of HTTP.
pub fn is_transient_error(error: &Value) -> bool {
    let field = |name| error[name].as_str().unwrap_or_default();
    let said = format!("{} {} {}", field("code"), field("type"), field("message")).to_lowercase();
    let status = error["code"].as_u64().and_then(|code| code.try_into().ok());
    if let Some(status) = status {
        return is_transient_status(status) && !signals_terminal_quota_denial(status, &said);
    }
    [
        "overload",
        "server_error",
        "service_unavailable",
        "temporarily unavailable",
        "server busy",
        "try again later",
        "an error occurred while processing your request",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

/// Which wish of a request the model can't fulfil, as the `code` of the failure: whoever chose
/// the model or the effort can choose another. The words are those of Ollama and OpenAI.
pub fn refused_by_model(status: u16, body: &str) -> Option<&'static str> {
    if status != 400 {
        return None;
    }
    let said = body.to_ascii_lowercase();
    let says = |sign: &str| said.contains(sign);
    let names_effort = says("reasoning.effort") || says("reasoning_effort");
    if says("does not support tools") {
        Some("tools_unsupported")
    } else if says("does not support thinking") {
        Some("thinking_unsupported")
    } else if !names_effort {
        None
    } else if says("unsupported parameter") || says("unrecognized request argument") {
        Some("thinking_unsupported")
    } else if says("unsupported value") || says("invalid value") {
        Some("effort_unsupported")
    } else {
        None
    }
}

/// The start of what the service sent, for a message or the log.
pub fn snippet(text: &str) -> String {
    let end = text.floor_char_boundary(200);
    let more = if end < text.len() { "…" } else { "" };
    format!("{}{more}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
