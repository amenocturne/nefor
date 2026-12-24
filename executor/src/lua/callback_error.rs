//! What happens when the executor calls a Lua function and it raises.
//!
//! A raised callback is a bug in the config or a library, not the outcome of
//! a request. The log gets the whole error and the bus one bounded event, so
//! a frontend can show it. Every callback the executor invokes reports here.

use mlua::Lua;

use super::{
    bindings::bus::kind_of,
    host::{publish, Host},
};
use crate::log_entry::{now, LogEntry};

/// Kind of the event; `lua/nefor/actor_protocol.lua` is its Lua definition.
const HANDLER_FAILED: &str = "actor.handler_failed";
const MESSAGE_BYTES: usize = 2048;
const CLIPPED: &str = "… (see engine log)";

pub(crate) fn raised(lua: &Lua, callback: &str, error: &mlua::Error) {
    tracing::error!(%error, callback, "Lua callback raised");
    if lua.app_data_ref::<Host>().is_none() {
        return;
    }
    let report = serde_json::json!({
        "type": "event",
        "from": "lua-executor",
        "ts": now(),
        "body": { "kind": HANDLER_FAILED, "message": clipped(error.to_string()) },
    });
    if let Err(error) = publish(lua, &[LogEntry::now(None, report.to_string())]) {
        tracing::error!(%error, "could not publish the Lua callback error");
    }
}

/// As [`raised`], for a callback given one bus row. A reader that fails on a
/// report is only logged: reporting it would feed the same reader again.
pub(crate) fn raised_for_row(lua: &Lua, callback: &str, error: &mlua::Error, payload: &str) {
    if kind_of(payload).as_deref() == Some(HANDLER_FAILED) {
        tracing::error!(%error, callback, "Lua callback raised on a callback error report");
    } else {
        raised(lua, callback, error);
    }
}

fn clipped(mut message: String) -> String {
    if message.len() > MESSAGE_BYTES {
        let end = (0..=MESSAGE_BYTES)
            .rev()
            .find(|&at| message.is_char_boundary(at))
            .unwrap_or_default();
        message.truncate(end);
        message.push_str(CLIPPED);
    }
    message
}
