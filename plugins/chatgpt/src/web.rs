//! One look at the web: a request to the service's search endpoint.

use nefor_provider_toolkit::refusal::snippet;
use serde_json::{json, Value};

use crate::response::session_id;
use crate::service::{Failure, SHORT};
use crate::{known, text, Provider};

pub(crate) async fn reply(provider: &Provider, asked: &Value) -> Result<Value, Failure> {
    // References to earlier results work only within one session, so the requests of one
    // conversation share it.
    let conversation = match text(asked, "conversation") {
        "" => &provider.conversation,
        conversation => conversation,
    };
    let body = json!({
        "id": session_id(conversation),
        "model": asked["model"],
        "commands": asked["commands"],
        "settings": {"allowed_callers": ["direct"], "external_web_access": true},
    });
    let login = provider.account.login().await?;
    let service = &provider.service;
    let found = service.post("alpha/search", &login, &body, SHORT).await?;
    if !found["output"].is_string() {
        let said = snippet(&found.to_string());
        return Err(format!("the service could not look at the web: {said}").into());
    }
    let fields = known(json!({
        "text": found["output"], "results": found["results"], "encrypted_output": found["encrypted_output"],
    }));
    if asked["commands"]["screenshot"].is_array() && is_not_shown(&found) {
        return Err(Failure {
            message: "web screenshot failed: provider could not resolve the screenshot call".into(),
            more: fields.into(),
            ..Failure::default()
        });
    }
    Ok(fields)
}

/// The service answers a screenshot it could not make with what went wrong, not with an
/// error.
fn is_not_shown(found: &Value) -> bool {
    let mut results = found["results"].as_array().into_iter().flatten();
    results.any(|result| {
        result["type"] == "text_result"
            && result["title"] == "Internal Error"
            && text(result, "snippet").starts_with("Unable to resolve screenshot call:")
    })
}
