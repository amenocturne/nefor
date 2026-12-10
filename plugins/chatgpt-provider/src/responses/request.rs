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

/// One conversation turn item. Tag is on `type` with snake_case values,
/// matching codex's `protocol/src/models.rs::ResponseItem`. The
/// minimal-but-useful set for v1:
///
///   - `message` — user/assistant text turns
///   - `function_call` — model invoking a tool
///   - `function_call_output` — result fed back to the model
///   - `web_search_call` — legacy provider-native state preserved opaquely when replayed
///   - `reasoning` — chain-of-thought (passed through verbatim across
///     turns to preserve state on the subscription path)
///   - `compaction` — native opaque compaction state returned by the
///     Responses compaction endpoint
///   - `compaction_summary` — server-provided compacted summary item;
///     keep it native because the backend may evolve its exact fields
///
/// Keep this enum in sync with every Responses item that can appear in
/// live stream output or compacted replacement history; unknown tags
/// fail loudly because dropping model-context items would corrupt the
/// next turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseItem {
    Message {
        role: String,
        content: Vec<MessageContent>,
    },
    FunctionCall {
        /// Server-assigned item id (`fc_…`). Populated on items
        /// received via SSE so the dispatcher can correlate streamed
        /// argument-delta events (keyed by item_id) back to the
        /// originating call. Optional + skip_serializing_if so locally
        /// constructed calls (e.g. tests, replay paths) don't have to
        /// invent one.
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
