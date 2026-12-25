//! A value on its way through a run.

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
    /// `None` for a `Unit` that a step made.
    pub(crate) value: Option<Value>,
}

impl Arrival {
    /// The value, which is null when there is none.
    pub(crate) fn value(&self) -> &Value {
        self.value.as_ref().unwrap_or(&Value::Null)
    }
}
