use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};
use std::collections::BTreeMap;

/// The kernel's verdict on a run it was asked to begin or on one applied
/// modification.
#[derive(Debug, Clone)]
pub(crate) struct ApplyOutcome {
    pub ok: bool,
    pub error: Option<String>,
}

pub(crate) struct RunMetadata<'a> {
    pub run_id: &'a str,
    pub run_name: &'a str,
    pub session_id: Option<&'a str>,
    pub principal: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
    pub model_snapshot: Option<&'a ExecutionModelSnapshot>,
    pub parent_run_id: Option<&'a str>,
}

// Serde's JsonValue otherwise accepts a missing field as null.
fn required_compaction_policy<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<JsonValue, D::Error> {
    JsonValue::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionResolvedModel {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Map<String, JsonValue>>,
    #[serde(deserialize_with = "required_compaction_policy")]
    pub compaction_policy: JsonValue,
}

impl ExecutionResolvedModel {
    fn validate(self, field: &str) -> Result<Self, String> {
        if self.provider.is_empty() {
            return Err(format!("{field}.provider must be a non-empty string"));
        }
        if self.model.is_empty() {
            return Err(format!("{field}.model must be a non-empty string"));
        }
        if self.reasoning_effort.as_deref() == Some("") {
            return Err(format!(
                "{field}.reasoning_effort must be a non-empty string when present"
            ));
        }
        let policy = &self.compaction_policy;
        let Some(fields) = policy.as_object() else {
            return Err(format!(
                "{field}.compaction_policy must be an explicit policy object"
            ));
        };
        if fields.len() == 1 && fields.get("kind") == Some(&JsonValue::String("Disabled".into())) {
            return Ok(self);
        }
        {
            let soft = fields.get("soft_percent").and_then(JsonValue::as_f64);
            let step = fields.get("step_percent").and_then(JsonValue::as_f64);
            let hard = fields.get("hard_percent").and_then(JsonValue::as_f64);
            let valid = match (soft, step, hard) {
                (Some(soft), Some(step), Some(hard)) => {
                    fields.len() == 3
                        && soft.is_finite()
                        && step.is_finite()
                        && hard.is_finite()
                        && soft > 0.0
                        && soft < hard
                        && hard <= 100.0
                        && step > 0.0
                }
                _ => false,
            };
            if !valid {
                return Err(format!(
                    "{field}.compaction_policy requires finite 0 < soft_percent < hard_percent <= 100 and step_percent > 0"
                ));
            }
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionModelSnapshot {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Map<String, JsonValue>>,
    #[serde(deserialize_with = "required_compaction_policy")]
    pub compaction_policy: JsonValue,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, ExecutionResolvedModel>,
}

impl ExecutionModelSnapshot {
    pub(crate) fn validate(self) -> Result<Self, String> {
        ExecutionResolvedModel {
            provider: self.provider.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            provider_options: self.provider_options.clone(),
            compaction_policy: self.compaction_policy.clone(),
        }
        .validate("model_snapshot")?;
        for (name, model) in &self.profiles {
            if name.is_empty() {
                return Err("model_snapshot.profiles keys must be non-empty strings".to_owned());
            }
            model
                .clone()
                .validate(&format!("model_snapshot.profiles[{name:?}]"))?;
        }
        Ok(self)
    }
}

/// Why a run context is torn down. Threaded through `end_run` onto every
/// `mag.actor_killed` the teardown emits — display semantics for consumers
/// (a completed run's sweep must not read as death), not mechanics: kill
/// handlers run and abort envelopes flush identically for every reason.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TeardownReason {
    RunComplete,
    RunFailed,
    Killed,
}

impl TeardownReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::RunComplete => "run_complete",
            Self::RunFailed => "run_failed",
            Self::Killed => "killed",
        }
    }
}

/// A run's terminal signal, surfaced from the sink through the kernel
/// (`mag.run_complete`). Carries the sink's final result INLINE: the terminal
/// reply is the one place the control plane consumes the result itself (the
/// lead relays it to the model).
#[derive(Debug, Clone)]
pub(crate) struct RunCompletion {
    pub result: Option<JsonValue>,
}

pub(crate) fn validate_source(schema: &mag::schema::TypeSchema, source: &str) -> JsonValue {
    match serde_json::from_str::<JsonValue>(source) {
        Ok(value) => serde_json::json!(schema.validate_value(value)),
        Err(error) => {
            let line = source
                .lines()
                .nth(error.line().saturating_sub(1))
                .unwrap_or("");
            let mut start = error.column().saturating_sub(81).min(line.len());
            while !line.is_char_boundary(start) {
                start += 1;
            }
            let excerpt = line[start..].chars().take(240).collect::<String>();
            serde_json::json!({"ok": false, "error": {
                "kind": "invalid_json", "code": "invalid_json",
                "message": error.to_string(), "line": error.line(), "column": error.column(),
                "excerpt": excerpt, "excerpt_start_column": start + 1,
            }})
        }
    }
}
