//! Asks the service to replace a conversation by a short, sealed item that stands for it.

use serde_json::{json, Value};

use crate::conversation::kept;
use crate::request::Request;
use crate::response::{failed, open, Event, Turn};
use crate::retry::{told, Retries};
use crate::service::Failure;
use crate::{Events, Provider};

pub(crate) async fn reply(
    provider: &Provider,
    asked: &Value,
    events: &Events,
) -> Result<Value, Failure> {
    let mut request = Request::read(provider, asked)?;
    let mut turn = Turn::new(&request.conversation);
    let mut retries = Retries::for_minutes(provider.service.longest_delay_ms);
    let mut attempt = 0;
    loop {
        let failure = match checkpoint(provider, &mut request, &mut turn).await {
            Ok(checkpoint) => return Ok(json!({"checkpoint": [checkpoint]})),
            Err(failure) => failure,
        };
        let Some(delay) = retries.delay(&failure) else {
            return Err(failure);
        };
        attempt += 1;
        // Said each time, so that a wait of minutes is never a silent one.
        events.send("retry", told(attempt, delay, &failure)).await;
        tokio::time::sleep(delay).await;
    }
}

async fn checkpoint(
    provider: &Provider,
    request: &mut Request,
    turn: &mut Turn,
) -> Result<Value, Failure> {
    let mut response = open(provider, &mut request.body, turn).await?;
    let mut sealed = None;
    loop {
        match response.next().await? {
            Event::Item { item, .. } => {
                let is_sealed = matches!(
                    item["type"].as_str(),
                    Some("compaction" | "context_compaction")
                );
                if is_sealed && item["encrypted_content"].is_string() {
                    sealed = Some(kept(item));
                }
            }
            Event::Completed { .. } | Event::Incomplete { .. } => {
                return sealed.ok_or_else(|| "the service returned no checkpoint".to_owned().into())
            }
            Event::Failed { response } => return Err(failed(&response)),
            _ => {}
        }
    }
}
