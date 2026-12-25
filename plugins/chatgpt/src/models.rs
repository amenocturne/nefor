//! What is known about the models: the service's list, and what they refused.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{json, Map, Value};

use crate::retry::Retries;
use crate::service::Failure;
use crate::{text, Provider};

/// The service lists some models only for a new version of Codex. The README says how to
/// find the newest.
const CODEX_VERSION: &str = "0.177.3";

#[derive(Default)]
pub(crate) struct Models {
    /// Those that call one tool at a time, by the last list.
    serial: Mutex<HashSet<String>>,
    /// Those that can think, but refuse to sum it up.
    without_summary: Mutex<HashSet<String>>,
}

fn locked(names: &Mutex<HashSet<String>>) -> MutexGuard<'_, HashSet<String>> {
    names.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Models {
    pub(crate) fn calls_in_parallel(&self, model: &str) -> bool {
        !locked(&self.serial).contains(model)
    }

    pub(crate) fn sums_up(&self, model: &str) -> bool {
        !locked(&self.without_summary).contains(model)
    }

    pub(crate) fn refuses_summary(&self, model: &Value) {
        let model = model.as_str().unwrap_or_default().to_owned();
        locked(&self.without_summary).insert(model);
    }
}

pub(crate) async fn reply(provider: &Provider) -> Result<Value, Failure> {
    // Without a login there are no models. That is not a failure.
    if !provider.account.is_connected() {
        return Ok(listed(&[]));
    }
    let mut retries = Retries::for_minutes(provider.service.longest_delay_ms);
    let list = loop {
        let login = provider.account.login().await?;
        let url = format!(
            "{}/models?client_version={CODEX_VERSION}",
            provider.service.base_url
        );
        // The list is JSON all the same. The service takes it so, and it isn't known what else.
        let accept = "text/event-stream";
        let failure = match provider.service.get(url, &login, accept).await {
            Ok(list) => break list,
            Err(failure) => failure,
        };
        let Some(delay) = retries.delay(&failure) else {
            return Err(failure);
        };
        tracing::warn!(error = failure.summary, "no list of models; asking again");
        tokio::time::sleep(delay).await;
    };
    let Some(models) = list["models"].as_array() else {
        return Err("the service returned no list of models".to_owned().into());
    };
    let serial = models
        .iter()
        .filter(|model| model["supports_parallel_tool_calls"] == false);
    *locked(&provider.models.serial) = serial.map(|model| text(model, "slug").into()).collect();
    Ok(listed(models))
}

fn listed(models: &[Value]) -> Value {
    let window = |field: &str| -> Map<String, Value> {
        let tokens = |model: &Value| model[field].as_u64().filter(|tokens| *tokens > 0);
        let known = |model: &Value| Some((text(model, "slug").to_owned(), tokens(model)?.into()));
        models.iter().filter_map(known).collect()
    };
    let names: Vec<_> = models.iter().map(|model| text(model, "slug")).collect();
    let reasoning = models
        .iter()
        .filter(|model| model["supports_reasoning_summaries"] == true)
        .map(|model| {
            let levels = ["none", "minimal", "low", "medium", "high", "xhigh"];
            let reasoning = json!({"levels": levels, "default": "medium"});
            (
                text(model, "slug").to_owned(),
                json!({"reasoning": reasoning}),
            )
        });
    json!({
        "models": names,
        "context_windows": window("context_window"),
        "max_context_windows": window("max_context_window"),
        "model_capabilities": reasoning.collect::<Map<_, _>>(),
    })
}
