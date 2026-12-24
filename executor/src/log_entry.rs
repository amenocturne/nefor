//! A row of the bus as the executor writes and reads it. To the engine it is a
//! string.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LogEntry {
    /// ISO 8601, UTC, with milliseconds.
    pub(crate) ts: String,
    /// `step` for what Lua sends; a config that publishes rows says what it
    /// wants.
    pub(crate) origin: Name,
    /// The actor it is meant for, if not for all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target: Option<Name>,
    pub(crate) payload: String,
}

impl LogEntry {
    /// What Lua or the executor sends now.
    pub(crate) fn now(target: Option<Name>, payload: String) -> Self {
        Self {
            ts: now(),
            origin: Name("step".into()),
            target,
            payload,
        }
    }
}

/// An actor's name, or `step`. Not empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Name(String);

#[derive(Debug, thiserror::Error)]
#[error("a name must not be empty")]
pub(crate) struct EmptyName;

impl TryFrom<String> for Name {
    type Error = EmptyName;

    fn try_from(name: String) -> Result<Self, EmptyName> {
        if name.is_empty() {
            return Err(EmptyName);
        }
        Ok(Self(name))
    }
}

impl Name {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// The time as rows and messages have it.
pub(crate) fn now() -> String {
    iso8601(time::OffsetDateTime::now_utc())
}

fn iso8601(at: time::OffsetDateTime) -> String {
    // The formatter of `time` leaves out zeros at the end of the fraction.
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.millisecond()
    )
}

#[cfg(test)]
mod tests;
