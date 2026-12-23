//! Wire types for the OpenAI Responses API request body.
//!
//! Field ordering, `skip_serializing_if`, and rename rules match the
//! shape codex-rs's server expects. The reference is
//! `codex-rs/codex-api/src/common.rs::ResponsesApiRequest`; we keep the
//! same wire footprint but drop fields nefor doesn't drive yet
//! (`client_metadata`, websocket-bridging shapes).

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

/// Canonical request body POSTed to `…/codex/responses`.
///
/// `tools` is `Vec<serde_json::Value>` because tool schemas are
/// pass-through — the server validates them, not us. Same logic for
/// `service_tier` / `prompt_cache_key`: opaque strings.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ResponsesApiRequest {
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(serialize_with = "serialize_request_items")]
    pub input: Vec<ResponseItem>,
    pub tools: Vec<serde_json::Value>,
    pub tool_choice: String,
    pub parallel_tool_calls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
    pub store: bool,
    pub stream: bool,
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextControls>,
}

impl ResponsesApiRequest {
    /// The fields nefor always sends the same way. The service keeps nothing
    /// of a request: each one brings the whole conversation.
    pub(crate) fn new(
        model: &str,
        conversation: &str,
        instructions: String,
        input: Vec<ResponseItem>,
        tools: Vec<Value>,
    ) -> Self {
        Self {
            model: model.to_owned(),
            instructions,
            input,
            tools,
            tool_choice: "auto".into(),
            parallel_tool_calls: false,
            reasoning: None,
            store: false,
            stream: true,
            include: Vec::new(),
            service_tier: None,
            prompt_cache_key: Some(super::thread_id(conversation)),
            text: None,
        }
    }

    /// The reasoning comes back sealed, for the next request to bring along.
    pub(crate) fn ask_reasoning(&mut self, asked: AskedReasoning) {
        let effort = match asked {
            AskedReasoning::Effort(effort) => Some(effort),
            AskedReasoning::ModelDefault => None,
            AskedReasoning::Nothing => {
                self.reasoning = None;
                self.include.clear();
                return;
            }
        };
        let summary = Some(ReasoningSummary::Concise);
        self.reasoning = Some(Reasoning { effort, summary });
        self.include = vec!["reasoning.encrypted_content".into()];
    }
}

/// What a request says about reasoning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AskedReasoning {
    Effort(ReasoningEffort),
    /// As much as the model does by itself.
    ModelDefault,
    /// The model refuses the field.
    Nothing,
}

/// Reasoning-track controls. Codex's protocol crate splits these into
/// two enums (`ReasoningEffort` in `openai_models.rs`,
/// `ReasoningSummary` in `config_types.rs`) — we mirror that split so
/// the wire serialization is identical.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<ReasoningSummary>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningSummary {
    Auto,
    Concise,
    Detailed,
    None,
}

/// Pass `text` through so callers can select the response format without
/// going through a second schema.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TextControls {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<Verbosity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Verbosity {
    Low,
    Medium,
    High,
}

/// A conversation item encoded with the Responses API’s `type` discriminator.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseItem {
    Message {
        role: String,
        content: Vec<MessageContent>,
    },
    FunctionCall {
        /// The service's own ID (`fc_…`). A call that comes from a message has
        /// none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        name: String,
        /// JSON-encoded string (the Responses API does not pre-parse
        /// tool arguments — we mirror that).
        arguments: String,
        call_id: String,
    },
    FunctionCallOutput {
        call_id: String,
        output: String,
    },
    WebSearchCall {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<WebSearchAction>,
        #[serde(flatten)]
        extra: Map<String, Value>,
    },
    Reasoning {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
        #[serde(default)]
        summary: Vec<ReasoningSummaryPart>,
    },
    Compaction {
        encrypted_content: String,
    },
    CompactionTrigger {},
    ContextCompaction {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
    },
    CompactionSummary {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<Value>,
        #[serde(flatten)]
        extra: Map<String, Value>,
    },
}

/// Serialize provider-context items for an outbound ChatGPT request. Response
/// item IDs remain in the durable context, but ChatGPT's non-stored Responses
/// requests follow Codex's normal lowering and omit hosted-search item IDs.
pub(crate) fn serialize_request_items<S>(
    items: &[ResponseItem],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let lowered = items
        .iter()
        .cloned()
        .map(|item| match item {
            ResponseItem::WebSearchCall {
                status,
                action,
                extra,
                ..
            } => ResponseItem::WebSearchCall {
                id: None,
                status,
                action,
                extra,
            },
            item => item,
        })
        .collect::<Vec<_>>();
    lowered.serialize(serializer)
}

/// A hosted web-search action. Optional known fields tolerate the partial
/// shapes emitted by `output_item.added`; `extra` preserves future actions and
/// fields for native replay without interpreting them as local tool calls.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebSearchAction {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queries: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Single content part inside a `Message`. The Responses API uses
/// distinct `input_text` / `output_text` types depending on who
/// authored the text (user vs. assistant) — we keep both so a single
/// `MessageContent` value round-trips through input and output paths.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageContent {
    InputText { text: String },
    InputImage { image_url: String },
    OutputText { text: String },
}

/// One summary segment inside a `Reasoning` item. Codex emits these as
/// `{ "type": "summary_text", "text": "…" }`; we mirror the tagged
/// shape so untouched values serialize identically.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReasoningSummaryPart {
    SummaryText { text: String },
}
