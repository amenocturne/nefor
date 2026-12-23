//! What is known about the models: the service's list, and what it leaves out.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use crate::account;
use crate::auth::AuthState;
use crate::dispatcher::{field, Provider, Sent};
use crate::error::ChatgptError;
use crate::responses::{ModelEntry, ReasoningEffort};

#[derive(Default)]
pub(crate) struct Models {
    listed: Mutex<HashMap<String, ModelEntry>>,
    /// Models that refused a request for its `reasoning` field.
    without_reasoning: Mutex<HashSet<String>>,
    /// The person's choice, for a request that names no model.
    selected: Mutex<Option<String>>,
}

impl Models {
    pub(crate) async fn selected(&self) -> Option<String> {
        self.selected.lock().await.clone()
    }

    async fn context_window(&self, model: &str) -> Option<u64> {
        let listed = self.listed.lock().await;
        listed
            .get(model)
            .and_then(context_window)
            .or_else(|| known_context_window(model))
    }

    /// Whether the model takes the `reasoning` field. When the list has not
    /// arrived, or does not say, the name has to do.
    pub(crate) async fn reasons(&self, model: &str) -> bool {
        if self.without_reasoning.lock().await.contains(model) {
            return false;
        }
        let listed = self.listed.lock().await;
        listed
            .get(model)
            .and_then(|entry| entry.supports_reasoning_summaries)
            .unwrap_or_else(|| name_suggests_reasoning(model))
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

/// The GPT-5 family and the `o` series.
fn name_suggests_reasoning(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    ["gpt-5", "o1", "o3", "o4"]
        .iter()
        .any(|family| model.starts_with(family))
}

/// Context windows of models whose entry in the list has none, as Codex's
/// bundled catalog has them. Only exact names: a new model does not get its
/// family's window until someone says so.
fn known_context_window(model: &str) -> Option<u64> {
    match model {
        "gpt-6.1-sol" | "gpt-6-sol" | "gpt-6-luna" | "gpt-5.6-sol" | "gpt-5.5" | "gpt-5.4"
        | "gpt-5.4-mini" | "gpt-5.3-codex" | "gpt-5.2-codex" | "gpt-5.2" | "gpt-5.1-codex-max"
        | "gpt-5.1-codex" | "gpt-5.1" | "gpt-5-codex" | "gpt-5" | "gpt-5.1-codex-mini"
        | "gpt-5-codex-mini" | "codex-auto-review" => Some(272_000),
        "gpt-oss-120b" | "gpt-oss-20b" => Some(128_000),
        _ => None,
    }
}

fn context_window(model: &ModelEntry) -> Option<u64> {
    model
        .context_length
        .filter(|window| *window > 0)
        .or_else(|| known_context_window(&model.slug))
}

/// Asks the service for its list and publishes it. A failure is news only to
/// someone who asked.
pub(crate) fn fetch(provider: &Arc<Provider>, asked: bool) {
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let list = async {
            let auth = account::credentials(&provider).await?;
            provider.client.list_models(&auth).await
        };
        match list.await {
            Ok(models) => {
                tracing::info!(count = models.len(), "fetched the model list");
                let body = listed(&models);
                let by_name = models.into_iter().map(|model| (model.slug.clone(), model));
                *provider.models.listed.lock().await = by_name.collect();
                provider.send("models.listed", body).await
            }
            Err(error) if !asked => {
                tracing::warn!(%error, "the model list failed");
                Ok(())
            }
            // Without a login there are no models. That is not a failure.
            Err(ChatgptError::NotConnected) => provider.send("models.listed", listed(&[])).await,
            Err(error) => {
                provider
                    .send(
                        "models.list_failed",
                        json!({ "message": error.to_string() }),
                    )
                    .await
            }
        }
    });
}

/// A listed model can be selected, and that needs its context window. One
/// without a known window is left out rather than given an invented one.
fn listed(models: &[ModelEntry]) -> Value {
    let mut names = Vec::new();
    let mut windows = Map::new();
    let mut largest = Map::new();
    let mut capabilities = Map::new();
    for model in models {
        let Some(window) = context_window(model) else {
            continue;
        };
        let name = &model.slug;
        names.push(name.clone());
        windows.insert(name.clone(), window.into());
        if let Some(window) = model.max_context_window.filter(|window| *window > 0) {
            largest.insert(name.clone(), window.into());
        }
        if model.supports_reasoning_summaries == Some(true) {
            let levels = ["none", "minimal", "low", "medium", "high", "xhigh"];
            let reasoning = json!({ "levels": levels, "default": "medium" });
            capabilities.insert(name.clone(), json!({ "reasoning": reasoning }));
        }
    }
    let mut body = json!({ "models": names });
    for (field, by_model) in [
        ("context_windows", windows),
        ("max_context_windows", largest),
        ("model_capabilities", capabilities),
    ] {
        if !by_model.is_empty() {
            body[field] = Value::Object(by_model);
        }
    }
    body
}

/// The person picks a model.
pub(crate) async fn select(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(model) = field(body, "model") else {
        tracing::warn!("model.set without a model; ignoring");
        return Ok(());
    };
    if provider.models.context_window(model).await.is_none() {
        let message = format!("model {model:?} has no known context window and cannot be selected");
        return provider
            .send("turn.error", json!({ "message": message }))
            .await;
    }
    *provider.models.selected.lock().await = Some(model.to_owned());
    provider
        .send("model.set_ack", json!({ "model": model }))
        .await?;
    // Picking one of this provider's models is as good as asking to log in.
    match provider.auth.snapshot().await.state {
        AuthState::LoginRequired | AuthState::Error(_) => account::log_in(provider).await,
        AuthState::Connected | AuthState::LoginInProgress => Ok(()),
    }
}

/// Nothing to remember: each request says its own effort. This only answers
/// whether the effort exists.
pub(crate) async fn set_reasoning(provider: &Provider, body: &Value) -> Sent {
    match reasoning_effort(&body["effort"]) {
        Ok(Some(effort)) => {
            provider
                .send("reasoning.set_ack", json!({ "effort": effort }))
                .await
        }
        Ok(None) => Ok(()),
        Err(message) => {
            provider
                .send("turn.error", json!({ "message": message }))
                .await
        }
    }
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
    fn a_model_is_listed_with_the_window_the_service_or_its_exact_name_gives() {
        let models = [
            entry(json!({ "slug": "gpt-6-sol", "supports_reasoning_summaries": true })),
            entry(json!({ "slug": "gpt-5.6-sol", "context_window": 999_999 })),
            entry(json!({ "slug": "custom", "context_window": 10, "max_context_window": 20 })),
            entry(json!({ "slug": "gpt-oss-20b", "max_context_window": 0 })),
            // No window of its own, and no exact name to go by.
            entry(json!({ "slug": "gpt-6", "supports_reasoning_summaries": true })),
            entry(json!({ "slug": "gpt-6-sol-preview", "max_context_window": 20 })),
        ];
        assert_eq!(
            listed(&models),
            json!({
                "models": ["gpt-6-sol", "gpt-5.6-sol", "custom", "gpt-oss-20b"],
                "context_windows": {
                    "gpt-6-sol": 272_000, "gpt-5.6-sol": 999_999, "custom": 10, "gpt-oss-20b": 128_000,
                },
                "max_context_windows": { "custom": 20 },
                "model_capabilities": { "gpt-6-sol": { "reasoning": {
                    "levels": ["none", "minimal", "low", "medium", "high", "xhigh"],
                    "default": "medium",
                } } },
            })
        );
        assert_eq!(listed(&[]), json!({ "models": [] }));
    }

    #[tokio::test]
    async fn a_model_reasons_when_the_list_says_so_or_else_by_its_name() {
        let models = Models::default();
        for (model, expected) in [
            ("gpt-5.5", true),
            ("O3-mini", true),
            ("gpt-4o", false),
            ("gpt-6", false),
        ] {
            assert_eq!(models.reasons(model).await, expected, "{model}");
        }
        let listed = [
            json!({ "slug": "gpt-6", "supports_reasoning_summaries": true }),
            json!({ "slug": "gpt-5.5", "supports_reasoning_summaries": false }),
            json!({ "slug": "gpt-5.4" }),
        ];
        let listed = listed.map(|fields| {
            let model = entry(fields);
            (model.slug.clone(), model)
        });
        *models.listed.lock().await = HashMap::from(listed);
        for (model, expected) in [("gpt-6", true), ("gpt-5.5", false), ("gpt-5.4", true)] {
            assert_eq!(models.reasons(model).await, expected, "{model}");
        }
        models.refused_reasoning("gpt-6").await;
        assert!(
            !models.reasons("gpt-6").await,
            "a refusal outweighs the list"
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
