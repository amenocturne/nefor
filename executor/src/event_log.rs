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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_plugin(name: &str) -> PluginName {
        PluginName::new(name).expect("valid plugin name")
    }

    #[test]
    fn origin_plugin_serializes_as_plain_string() {
        let entry = LogEntry {
            ts: "2026-04-23T12:00:00.000Z".into(),
            origin: Origin::Plugin(mk_plugin("mock-plugin")),
            target: None,
            payload: "hi".into(),
        };
        let line = serde_json::to_string(&entry).expect("serialize");
        assert!(
            line.contains(r#""origin":"mock-plugin""#),
            "plugin origin should be a bare string: {line}"
        );
    }

    #[test]
    fn origin_step_serializes_as_literal_step() {
        let entry = LogEntry {
            ts: "2026-04-23T12:00:00.000Z".into(),
            origin: Origin::Step,
            target: None,
            payload: "hi".into(),
        };
        let line = serde_json::to_string(&entry).expect("serialize");
        assert!(
            line.contains(r#""origin":"step""#),
            "step origin should be the literal \"step\": {line}"
        );
    }

    #[test]
    fn origin_target_omitted_when_none() {
        let entry = LogEntry {
            ts: "2026-04-23T12:00:00.000Z".into(),
            origin: Origin::Step,
            target: None,
            payload: "hi".into(),
        };
        let line = serde_json::to_string(&entry).expect("serialize");
        assert!(
            !line.contains("\"target\""),
            "target=None must be omitted: {line}"
        );
    }

    #[test]
    fn origin_target_present_when_some() {
        let entry = LogEntry {
            ts: "2026-04-23T12:00:00.000Z".into(),
            origin: Origin::Step,
            target: Some(mk_plugin("nefor-tui")),
            payload: "hi".into(),
        };
        let line = serde_json::to_string(&entry).expect("serialize");
        assert!(
            line.contains(r#""target":"nefor-tui""#),
            "target=Some must serialize: {line}"
        );
    }

    #[test]
    fn plugin_name_reserves_step() {
        assert!(PluginName::new("step").is_err());
    }
}
