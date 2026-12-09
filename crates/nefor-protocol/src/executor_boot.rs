//! One-time, connection-scoped startup exchange. Neither frame is a log row.
use std::num::NonZeroU64;

use crate::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const REGISTER_PEER: &str = "engine.executor.register_peer";
pub const REGISTER_OUTCOME: &str = "engine.executor.register_outcome";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    pub request_id: NonZeroU64,
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub foreground: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegisterOutcome {
    Registered,
    Refused { reason: String },
}

impl RegisterRequest {
    pub fn encode(&self) -> String {
        let mut frame = body(REGISTER_PEER);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("name".into(), self.name.as_str().into());
        frame.insert("command".into(), serde_json::json!(&self.command));
        if self.foreground {
            frame.insert("foreground".into(), true.into());
        }
        PluginOutgoing::event(frame).to_line() + "\n"
    }

    pub fn decode(line: &str) -> Option<Self> {
        let Body::Event(mut frame) = PluginOutgoing::parse_line(line).ok()?.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != REGISTER_PEER {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterReceipt {
    pub request_id: NonZeroU64,
    pub outcome: RegisterOutcome,
}

impl RegisterReceipt {
    pub fn encode(&self) -> String {
        let mut frame = body(REGISTER_OUTCOME);
        frame.insert("request_id".into(), self.request_id.get().into());
        frame.insert("outcome".into(), serde_json::json!(&self.outcome));
        Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
    }

    pub fn decode(line: &str) -> Option<Self> {
        let envelope = Envelope::parse_line(line).ok()?;
        if envelope.from != PluginName::engine() {
            return None;
        }
        let Body::Event(mut frame) = envelope.body else {
            return None;
        };
        if frame.remove("kind")?.as_str()? != REGISTER_OUTCOME {
            return None;
        }
        serde_json::from_value(Value::Object(frame)).ok()
    }
}

pub const LOCAL_SPAWN: &str = "engine.executor.local_spawn";
pub const LOCAL_SPAWN_ACK: &str = "engine.executor.local_spawn_ack";

// The request carries no command or child identity. The broker only latches
// uncertainty before the executor is allowed to create a local process.
pub fn encode_local_spawn(id: NonZeroU64) -> String {
    let mut frame = body(LOCAL_SPAWN);
    frame.insert("request_id".into(), id.get().into());
    PluginOutgoing::event(frame).to_line() + "\n"
}

pub fn decode_local_spawn(line: &str) -> Option<NonZeroU64> {
    let Body::Event(frame) = PluginOutgoing::parse_line(line).ok()?.body else {
        return None;
    };
    control_id(frame, LOCAL_SPAWN)
}

pub fn local_spawn_ack(id: NonZeroU64) -> String {
    let mut frame = body(LOCAL_SPAWN_ACK);
    frame.insert("request_id".into(), id.get().into());
    Envelope::event(PluginName::engine(), Timestamp::now(), frame).to_line()
}

pub fn decode_local_spawn_ack(line: &str) -> Option<NonZeroU64> {
    let env = Envelope::parse_line(line).ok()?;
    if env.from != PluginName::engine() {
        return None;
    }
    let Body::Event(frame) = env.body else {
        return None;
    };
    control_id(frame, LOCAL_SPAWN_ACK)
}

fn control_id(frame: Map<String, Value>, kind: &str) -> Option<NonZeroU64> {
    if frame.len() != 2 || frame.get("kind")?.as_str()? != kind {
        return None;
    }
    NonZeroU64::new(frame.get("request_id")?.as_u64()?)
}

pub const BOOT_READY: &str = "engine.executor.boot_ready";
pub const BOOT_ACCEPTED: &str = "engine.executor.boot_accepted";

fn body(kind: &str) -> Map<String, Value> {
    Map::from_iter([("kind".into(), kind.into())])
}

fn matches(body: Body, kind: &str) -> bool {
    matches!(body, Body::Event(b) if b.len() == 1 && b.get("kind").and_then(Value::as_str) == Some(kind))
}

pub fn ready_line() -> String {
    PluginOutgoing::event(body(BOOT_READY)).to_line()
}

pub fn is_ready(line: &str) -> bool {
    PluginOutgoing::parse_line(line).is_ok_and(|msg| matches(msg.body, BOOT_READY))
}

pub fn accepted_line() -> String {
    Envelope::event(PluginName::engine(), Timestamp::now(), body(BOOT_ACCEPTED)).to_line()
}

pub fn is_accepted(line: &str) -> bool {
    Envelope::parse_line(line)
        .is_ok_and(|msg| msg.from == PluginName::engine() && matches(msg.body, BOOT_ACCEPTED))
}
