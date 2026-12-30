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
