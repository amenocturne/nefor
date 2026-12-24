//! Application rows encoded and decoded by the Lua executor.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::newtypes::{PluginName, Timestamp};

/// Where a given line in the log came from.
///
/// `Origin::Plugin(name)` serializes as the plugin's name; `Origin::Step`
/// serializes as the literal `"step"`. `PluginName` construction reserves
/// `"step"` so the two wire forms can never collide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Named origin supplied by the publisher.
    Plugin(PluginName),
    /// A Lua emission, serialized as `step`.
    Step,
}

const STEP_ORIGIN: &str = "step";

impl Serialize for Origin {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Origin::Plugin(name) => s.serialize_str(name.as_str()),
            Origin::Step => s.serialize_str(STEP_ORIGIN),
        }
    }
}

impl<'de> Deserialize<'de> for Origin {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        if raw == STEP_ORIGIN {
            return Ok(Origin::Step);
        }
        // A stored origin may be `engine`, a name spawns cannot take.
        let pn: PluginName =
            serde_json::from_value(Value::String(raw)).map_err(serde::de::Error::custom)?;
        Ok(Origin::Plugin(pn))
    }
}

/// A row as seen by Lua subscribers, not the bus wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Wall-clock timestamp (ISO-8601 UTC, ms precision).
    pub ts: String,
    /// Who produced the line.
    pub origin: Origin,
    /// For `Origin::Step` emissions, the intended plugin target (if any).
    /// `None` means broadcast or untargeted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PluginName>,
    /// Raw line text — verbatim, with no trailing newline.
    pub payload: String,
}

impl LogEntry {
    /// A row Lua or the executor appends now.
    pub(crate) fn step(target: Option<PluginName>, payload: String) -> Self {
        Self {
            ts: Timestamp::now().to_iso8601(),
            origin: Origin::Step,
            target,
            payload,
        }
    }
}
