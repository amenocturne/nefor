//! One look at the web: a request to the service's search endpoint, which runs
//! beside the completions.

use serde_json::{json, Value};

use super::{SearchRequest, SearchResponse, WebCommand};
use crate::account;
use crate::dispatcher::{field, Events, Provider};
use crate::error::{ChatgptError, Stop};
use crate::responses::ResponsesTurnContext;

pub(crate) async fn answer(events: Events, body: Value) -> Result<Value, Stop> {
    let request = read(&events.provider, &body)?;
    let auth = account::credentials(&events.provider)
        .await
        .map_err(|error| match error {
            ChatgptError::NotConnected => {
                "auth not connected; cannot execute web request".to_owned()
            }
            error => format!("web auth refresh failed: {error}"),
        })?;
    let found = events.provider.web.execute(&request, &auth).await;
    let found = found.map_err(|error| error.to_string())?;
    let problem = found.semantic_error_for(&request.commands);
    let mut fields = said(found);
    match problem {
        None => Ok(fields),
        // The service answers a screenshot it could not make with what went
        // wrong, not with an error.
        Some(problem) => {
            fields["message"] = problem.into();
            Err(Stop::Failed(fields))
        }
    }
}

fn said(found: SearchResponse) -> Value {
    let mut fields = json!({ "text": found.output });
    if let Some(results) = found.results {
        fields["results"] = results.into();
    }
    if let Some(state) = found.encrypted_output {
        fields["encrypted_output"] = state.into();
    }
    fields
}

fn read(provider: &Provider, body: &Value) -> Result<SearchRequest, String> {
    let model = field(body, "model").ok_or("web request is missing a model")?;
    let command = WebCommand::from_commands(&body["commands"])?;
    // References to earlier results work only within one session, so the
    // requests of one conversation share it.
    let conversation = field(body, "conversation").unwrap_or(&provider.id);
    let session = ResponsesTurnContext::for_conversation(conversation).session_id;
    Ok(SearchRequest::new(session, model, command))
}
