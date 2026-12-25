//! A value on its way through a run.

use serde::Serialize;
use serde_json::Value;

use crate::types::Type;

/// What a node said on one of its wires, and where it came from.
#[derive(Debug, Clone)]
pub(crate) struct Arrival {
    pub(crate) id: String,
    pub(crate) from: String,
    /// The output or the message it began as.
    pub(crate) edge_id: String,
    pub(crate) wire: String,
    pub(crate) ty: Type,
    /// Which alternative of an ADT the value is.
    pub(crate) constructor_id: Option<String>,
    pub(crate) payload: Payload,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Payload {
    /// The value as its node said it.
    pub(crate) value: Option<Value>,
    /// The value that has the type, where `value` is more than that: around an item
    /// of a stream `value` keeps what the whole list was wrapped in.
    pub(crate) semantic: Option<Value>,
    pub(crate) stream: Option<StreamEvent>,
}

/// A `DynamicList` travels as its items, in order, and then their count.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum StreamEvent {
    Item { collection: String, index: u64 },
    Complete { collection: String, count: u64 },
}

impl Payload {
    pub(crate) fn of(value: Value) -> Self {
        Self {
            value: Some(value),
            ..Self::default()
        }
    }

    /// The value that has the type.
    pub(crate) fn typed_value(&self) -> &Value {
        let value = self.semantic.as_ref().or(self.value.as_ref());
        value.unwrap_or(&Value::Null)
    }

    /// The payload as messages carry it, `kind` being its wire.
    pub(crate) fn named<'a>(&'a self, kind: &'a str) -> impl Serialize + 'a {
        #[derive(Serialize)]
        struct Named<'a> {
            kind: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            value: &'a Option<Value>,
            #[serde(rename = "semantic_value", skip_serializing_if = "Option::is_none")]
            semantic: &'a Option<Value>,
            #[serde(rename = "dynamic", skip_serializing_if = "Option::is_none")]
            stream: &'a Option<StreamEvent>,
        }
        Named {
            kind,
            value: &self.value,
            semantic: &self.semantic,
            stream: &self.stream,
        }
    }
}
