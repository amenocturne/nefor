//! The web tools: each call is one request to the service's search endpoint,
//! which runs beside the completions.

use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{SearchRequest, SearchResponse, WebCommand};
use crate::account;
use crate::dispatcher::{field, Provider, Sent};
use crate::error::ChatgptError;
use crate::responses::ResponsesTurnContext;

pub(crate) async fn start(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(id) = field(body, "id").map(str::to_owned) else {
        tracing::warn!("web.request without an id; ignoring");
        return Ok(());
    };
    let request = match read(body) {
        Ok(request) => request,
        Err(error) => return finish(provider, &id, Err(error)).await,
    };
    let Some(cancelled) = provider.web_calls.open(&id).await else {
        let error = format!("web request `{id}` is already in flight");
        return finish(provider, &id, Err(error)).await;
    };
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let result = tokio::select! {
            biased;
            _ = cancelled.cancelled() => return Ok(()),
            result = run(&provider, &request, &cancelled) => result,
        };
        if provider.web_calls.close(&id, &cancelled).await {
            finish(&provider, &id, result).await?;
        }
        Ok(())
    });
    Ok(())
}

/// Unlike the other requests, a cancelled call is answered: it is a tool's
/// result.
pub(crate) async fn cancel(provider: &Provider, body: &Value) -> Sent {
    let Some(id) = field(body, "id") else {
        return Ok(());
    };
    if provider.web_calls.take(Some(id)).await {
        finish(provider, id, Err("web request cancelled".into())).await?;
    }
    Ok(())
}

fn read(body: &Value) -> Result<SearchRequest, String> {
    let model = field(body, "model").ok_or("web request is missing an acknowledged model")?;
    let command = WebCommand::from_commands(
        body.get("commands")
            .ok_or("web request missing `commands`")?,
    )?;
    // References to earlier results work only within one session, so the
    // calls of one conversation share it.
    let invocation = &body["invocation"];
    let scope = ["conversation_id", "root_conversation_id", "session_id"]
        .iter()
        .find_map(|scope| field(invocation, scope))
        .ok_or("web request names no conversation")?;
    let session = ResponsesTurnContext::for_conversation(scope).session_id;
    Ok(SearchRequest::new(session, model, command))
}

/// What the service found, and the error it can report beside it: for a
/// screenshot it could not make, it still says what went wrong.
type Found = (SearchResponse, Option<&'static str>);

async fn run(
    provider: &Provider,
    request: &SearchRequest,
    cancelled: &CancellationToken,
) -> Result<Found, String> {
    let auth = account::credentials(provider)
        .await
        .map_err(|error| match error {
            ChatgptError::NotConnected => {
                "auth not connected; cannot execute web request".to_owned()
            }
            error => format!("web auth refresh failed: {error}"),
        })?;
    let found = provider.web.execute(request, &auth, cancelled).await;
    let found = found.map_err(|error| error.to_string())?;
    let error = found.semantic_error_for(&request.commands);
    Ok((found, error))
}

async fn finish(provider: &Provider, id: &str, result: Result<Found, String>) -> Sent {
    let mut body = json!({ "id": id });
    match result {
        Ok((response, error)) => {
            if let Some(error) = error {
                body["error"] = error.into();
            }
            body["output"] = json!({ "text": response.output });
            if let Some(results) = response.results {
                body["output"]["results"] = results.into();
            }
            if let Some(state) = response.encrypted_output {
                body["provider_state"] = json!({ "encrypted_output": state });
            }
        }
        Err(error) => body["error"] = error.into(),
    }
    provider.send("web.result", body).await
}
