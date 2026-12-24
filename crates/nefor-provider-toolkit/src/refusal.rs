//! What a service means when it answers with an error.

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

/// The start of what the service sent, for a message or the log.
pub fn snippet(text: &str) -> String {
    let end = text.floor_char_boundary(200);
    let more = if end < text.len() { "…" } else { "" };
    format!("{}{more}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Cut inside a character, a string panics, and that ends the process.
    #[test]
    fn snippet_cuts_between_characters() {
        let text = format!("a{}", "ж".repeat(150));
        assert_eq!(snippet(&text), format!("a{}…", "ж".repeat(99)));
    }
}
