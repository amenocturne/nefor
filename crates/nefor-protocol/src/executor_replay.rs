//! Ordinary stdout batches carried to the current executor.
//! Positions refer to the broker's existing log; frames are not log entries.

use crate::{Body, Envelope, PluginName, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Map;

pub const PEER_INPUT: &str = "engine.executor.peer_input";

/// Live ingress, not a row. `through` is the canonical log tail at admission.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PeerInput {
    pub source: PluginName,
    pub through: usize,
    pub lines: Vec<String>,
}

impl PeerInput {
    pub fn encode(&self) -> String {
        Envelope::event(
            PluginName::engine(),
            Timestamp::now(),
            Map::from_iter([
                ("kind".into(), PEER_INPUT.into()),
                ("input".into(), serde_json::json!(self)),
            ]),
        )
        .to_line()
            + "\n"
    }

    pub fn decode(line: &str) -> Option<Self> {
        let env = Envelope::parse_line(line).ok()?;
        let Body::Event(mut body) = env.body else {
            return None;
        };
        if env.from != PluginName::engine()
            || body.len() != 2
            || body.get("kind")?.as_str()? != PEER_INPUT
        {
            return None;
        }
        let input: Self = serde_json::from_value(body.remove("input")?).ok()?;
        (!input.lines.is_empty()).then_some(input)
    }
}
