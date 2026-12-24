//! What is known about the models: the service's list, and what they refused.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use crate::account;
use crate::dispatcher::Events;
use crate::error::{ChatgptError, Stop};
use crate::responses::{AskedReasoning, ModelEntry, ReasoningEffort};

#[derive(Default)]
pub(crate) struct Models {
    listed: Mutex<HashMap<String, ModelEntry>>,
    /// Models that refused a request for its `reasoning` field.
    without_reasoning: Mutex<HashSet<String>>,
}

impl Models {
    /// Every model is asked to reason, as Codex does, until it refuses.
    /// `effort` is `None` when nobody chose one.
    pub(crate) async fn reasoning(
        &self,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> AskedReasoning {
        if self.without_reasoning.lock().await.contains(model) {
            return AskedReasoning::Nothing;
        }
        effort.map_or(AskedReasoning::ModelDefault, AskedReasoning::Effort)
    }

    /// Whether the model may call several tools at once. All can, unless the
    /// list says otherwise.
    pub(crate) async fn calls_in_parallel(&self, model: &str) -> bool {
        let listed = self.listed.lock().await;
        listed
            .get(model)
            .is_none_or(|entry| entry.supports_parallel_tool_calls)
    }

    pub(crate) async fn refused_reasoning(&self, model: &str) {
        self.without_reasoning.lock().await.insert(model.to_owned());
    }
}

/// The service's list. Without a login there are no models. That is not a
/// failure.
pub(crate) async fn answer(events: Events, _body: Value) -> Result<Value, Stop> {
    let provider = &events.provider;
    let list = async {
        let auth = account::credentials(provider).await?;
        provider.client.list_models(&auth).await
    };
    let models = match list.await {
        Ok(models) => models,
        Err(ChatgptError::NotConnected) => Vec::new(),
        Err(error) => return Err(error.to_string().into()),
    };
    tracing::info!(count = models.len(), "fetched the model list");
    let body = listed(&models);
    let by_name = models.into_iter().map(|model| (model.slug.clone(), model));
    *provider.models.listed.lock().await = by_name.collect();
    Ok(body)
}

fn listed(models: &[ModelEntry]) -> Value {
    let mut names = Vec::new();
    let mut windows = Map::new();
    let mut largest = Map::new();
    let mut capabilities = Map::new();
    for model in models {
        let name = &model.slug;
        names.push(name.clone());
        if let Some(window) = model.context_length.filter(|window| *window > 0) {
            windows.insert(name.clone(), window.into());
        }
        if let Some(window) = model.max_context_window.filter(|window| *window > 0) {
            largest.insert(name.clone(), window.into());
        }
        if model.supports_reasoning_summaries {
            let levels = ["none", "minimal", "low", "medium", "high", "xhigh"];
            let reasoning = json!({ "levels": levels, "default": "medium" });
            capabilities.insert(name.clone(), json!({ "reasoning": reasoning }));
        }
    }
    json!({
        "models": names,
        "context_windows": windows,
        "max_context_windows": largest,
        "model_capabilities": capabilities,
    })
}

pub(crate) fn reasoning_effort(value: &Value) -> Result<Option<ReasoningEffort>, String> {
    match value.as_str() {
        None | Some("") => Ok(None),
        Some(name) => {
            // The ways people write them.
            let effort = match name.to_ascii_lowercase().as_str() {
                "off" => "none".into(),
                "x-high" => "xhigh".into(),
                effort => effort.to_owned(),
            };
            serde_json::from_value(effort.into())
                .map(Some)
                .map_err(|_| format!("unsupported reasoning effort `{name}`"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fields: Value) -> ModelEntry {
        serde_json::from_value(fields).unwrap()
    }

    #[test]
    fn a_model_is_listed_with_what_the_service_says_of_it() {
        let models = [
            entry(json!({ "slug": "gpt-6-sol", "supports_reasoning_summaries": true })),
            entry(json!({ "slug": "custom", "context_window": 10, "max_context_window": 20 })),
            entry(json!({ "slug": "gpt-oss-20b", "context_window": 0, "max_context_window": 0 })),
        ];
        assert_eq!(
            listed(&models),
            json!({
                "models": ["gpt-6-sol", "custom", "gpt-oss-20b"],
                "context_windows": { "custom": 10 },
                "max_context_windows": { "custom": 20 },
                "model_capabilities": { "gpt-6-sol": { "reasoning": {
                    "levels": ["none", "minimal", "low", "medium", "high", "xhigh"],
                    "default": "medium",
                } } },
            })
        );
    }

    #[test]
    fn an_effort_is_one_the_service_knows() {
        for (name, effort) in [
            ("low", ReasoningEffort::Low),
            ("High", ReasoningEffort::High),
            ("off", ReasoningEffort::None),
            ("x-high", ReasoningEffort::XHigh),
        ] {
            assert_eq!(reasoning_effort(&json!(name)), Ok(Some(effort)), "{name}");
        }
        assert_eq!(reasoning_effort(&Value::Null), Ok(None));
        assert_eq!(
            reasoning_effort(&json!("Huge")),
            Err("unsupported reasoning effort `Huge`".into())
        );
    }
}
