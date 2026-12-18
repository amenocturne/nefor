//! Distinct sender and timestamp types prevent field swaps at wire boundaries.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::OffsetDateTime;

/// A process name, as a config spawns it and as log rows carry it.
///
/// Use [`PluginName::new`] for names taken from spawn settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PluginName(String);

/// Error returned when a [`PluginName`] fails validation.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PluginNameError {
    /// The name was the empty string.
    #[error("plugin name must not be empty")]
    Empty,
    /// The name collided with a reserved identity (e.g. `"engine"`, `"step"`).
    #[error("plugin name \"{0}\" is reserved")]
    Reserved(String),
}

/// Reserved sender names. `engine` identifies composition-authored messages; `step`
/// identifies synthetic session-log messages.
const RESERVED_PLUGIN_NAMES: &[&str] = &["engine", "step"];

impl PluginName {
    /// Construct a [`PluginName`], rejecting the empty string and any
    /// reserved identity (see [`RESERVED_PLUGIN_NAMES`]).
    pub fn new(name: impl Into<String>) -> Result<Self, PluginNameError> {
        let name = name.into();
        if name.is_empty() {
            return Err(PluginNameError::Empty);
        }
        if RESERVED_PLUGIN_NAMES.iter().any(|r| *r == name) {
            return Err(PluginNameError::Reserved(name));
        }
        Ok(Self(name))
    }

    /// View the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for PluginName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for PluginName {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PluginName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        // Accept "engine" on the wire so receivers can parse composition-stamped
        // envelopes; spawn-name callers validate with `PluginName::new`.
        if raw.is_empty() {
            return Err(serde::de::Error::custom(PluginNameError::Empty));
        }
        Ok(PluginName(raw))
    }
}

/// Composition-stamped timestamp, serialized as ISO 8601 UTC with millisecond precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// Wrap an [`OffsetDateTime`] truncated to millisecond precision.
    /// The spec mandates millisecond precision on the wire; truncating at
    /// construction guarantees round-trip stability regardless of how the
    /// caller obtained the value.
    pub fn from_offset(dt: OffsetDateTime) -> Self {
        let ns = dt.nanosecond();
        let truncated_ns = (ns / 1_000_000) * 1_000_000;
        // Truncating nanoseconds stays in [0, 1e9); fallback avoids panicking.
        let dt = dt.replace_nanosecond(truncated_ns).unwrap_or(dt);
        Self(dt)
    }

    /// Current UTC wall clock, truncated to milliseconds.
    pub fn now() -> Self {
        Self::from_offset(OffsetDateTime::now_utc())
    }

    /// Format as ISO-8601 UTC with millisecond precision.
    pub fn to_iso8601(&self) -> String {
        // The default ISO 8601 formatter varies the number of fractional digits;
        // the wire format requires fixed millisecond precision.
        let dt = self.0;
        let ms = dt.nanosecond() / 1_000_000;
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            dt.year(),
            u8::from(dt.month()),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
            ms
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_name_rejects_empty() {
        assert_eq!(PluginName::new(""), Err(PluginNameError::Empty));
    }

    #[test]
    fn plugin_name_rejects_engine() {
        assert_eq!(
            PluginName::new("engine"),
            Err(PluginNameError::Reserved("engine".into()))
        );
    }

    #[test]
    fn plugin_name_rejects_step() {
        assert_eq!(
            PluginName::new("step"),
            Err(PluginNameError::Reserved("step".into()))
        );
    }

    #[test]
    fn plugin_name_accepts_normal() {
        let n = PluginName::new("mock-plugin").expect("valid");
        assert_eq!(n.as_str(), "mock-plugin");
    }

    #[test]
    fn plugin_name_deserialize_accepts_engine() {
        let n: PluginName =
            serde_json::from_str(r#""engine""#).expect("engine is valid on the wire");
        assert_eq!(n.as_str(), "engine");
    }

    #[test]
    fn plugin_name_deserialize_rejects_empty() {
        let err = serde_json::from_str::<PluginName>(r#""""#).unwrap_err();
        assert!(err.to_string().contains("empty"));
    }

    #[test]
    fn timestamp_truncates_submillisecond() {
        let t = Timestamp::from_offset(time::macros::datetime!(2026-04-21 12:34:56.789123456 UTC));
        assert_eq!(t.to_iso8601(), "2026-04-21T12:34:56.789Z");
    }
}
