//! Read-only snapshots of the broker's connected peers on owned config stdio.
use std::num::NonZeroU64;

use crate::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::Deserialize;
use serde_json::{Map, Value};

pub const PLUGINS: &str = "engine.executor.plugins";
pub const PLUGINS_OUTCOME: &str = "engine.executor.plugins_outcome";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsRequest {
    pub request_id: NonZeroU64,
}

impl PluginsRequest {
    pub fn encode(&self) -> String {
        let body = Map::from_iter([
            ("kind".into(), PLUGINS.into()),
            ("request_id".into(), self.request_id.get().into()),
        ]);
        PluginOutgoing::event(body).to_line() + "\n"
    }

    pub fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != PLUGINS {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsResponse {
    pub request_id: NonZeroU64,
    pub names: Vec<PluginName>,
}

impl PluginsResponse {
    pub fn encode(&self) -> String {
        let body = Map::from_iter([
            ("kind".into(), PLUGINS_OUTCOME.into()),
            ("request_id".into(), self.request_id.get().into()),
            ("names".into(), serde_json::json!(&self.names)),
        ]);
        Envelope::event(PluginName::engine(), Timestamp::now(), body).to_line() + "\n"
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut body) = envelope.body else {
            return None;
        };
        if body.remove("kind")?.as_str()? != PLUGINS_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(body)).ok()
    }
}
