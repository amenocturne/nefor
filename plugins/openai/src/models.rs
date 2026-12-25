//! The models a service has.

use std::time::Duration;

use nefor_provider_toolkit::refusal::snippet;
use serde_json::{json, Map, Value};

use crate::service::Service;

impl Service {
    /// The fields of `models.listed`, or of `models.failed`.
    pub(crate) async fn models(&self) -> Result<Value, Value> {
        let failed = |message: String| json!({"message": message});
        let request = self.http.get(format!("{}/v1/models", self.config.base_url));
        let limit = Duration::from_millis(self.config.retry_policy.short_request_timeout_ms);
        let request = self.with_key(request.timeout(limit));
        let unreachable = |error: reqwest::Error| failed(format!("request failed: {error}"));
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(unreachable)?;
        if status == 200 {
            let list: Value = serde_json::from_slice(&body).unwrap_or_default();
            return Ok(listed(&list));
        }
        let mut error = failed(format!(
            "HTTP {status}: {}",
            snippet(&String::from_utf8_lossy(&body))
        ));
        if status == 401 {
            error["code"] = "unauthorized".into();
        }
        Err(error)
    }
}

fn listed(list: &Value) -> Value {
    let mut models = Vec::new();
    let (mut windows, mut capabilities) = (Map::new(), Map::new());
    for model in list["data"].as_array().into_iter().flatten() {
        let Some(id) = model["id"].as_str() else {
            continue;
        };
        models.push(id);
        // vLLM, LiteLLM, OpenRouter, Groq.
        let names = [
            "max_model_len",
            "max_input_tokens",
            "context_length",
            "context_window",
        ];
        if let Some(window) = names.iter().find_map(|name| model[name].as_u64()) {
            windows.insert(id.into(), window.into());
        }
        let names = [
            "reasoning_efforts",
            "supported_reasoning_efforts",
            "reasoning_effort_levels",
            "thinking_levels",
        ];
        let levels = names.iter().find_map(|name| model[name].as_array());
        if let Some(levels) = levels.filter(|levels| !levels.is_empty()) {
            let names = ["default_reasoning_effort", "default_thinking_level"];
            let default = names.iter().find_map(|name| model[name].as_str());
            capabilities.insert(
                id.into(),
                json!({"reasoning": {"levels": levels, "default": default}}),
            );
        }
    }
    models.sort_unstable();
    let known = |found: Map<String, Value>| (!found.is_empty()).then_some(found);
    json!({"models": models, "context_windows": known(windows), "model_capabilities": known(capabilities)})
}
