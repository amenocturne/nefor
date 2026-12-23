//! What happens when the executor calls a Lua function and it raises.
//!
//! A raised callback is a bug in the config or a library, not the outcome of
//! a request. The log gets the whole error and the bus one bounded event, so
//! a frontend can show it. Every callback the executor invokes reports here.

use std::sync::Arc;

use mlua::Lua;

/// Kind of the event; `lua/nefor/actor_protocol.lua` is its Lua definition.
const HANDLER_FAILED: &str = "actor.handler_failed";
const MESSAGE_BYTES: usize = 2048;
const CLIPPED: &str = "… (see engine log)";

type Publish = Arc<dyn Fn(&Lua, String) -> mlua::Result<()> + Send + Sync>;

struct Publisher(Publish);

/// Where reports are published. Without it, errors are only logged.
pub(crate) fn publish_with(
    lua: &Lua,
    publish: impl Fn(&Lua, String) -> mlua::Result<()> + Send + Sync + 'static,
) {
    lua.set_app_data(Publisher(Arc::new(publish)));
}

pub(crate) fn raised(lua: &Lua, callback: &str, error: &mlua::Error) {
    tracing::error!(%error, callback, "Lua callback raised");
    let publish = lua
        .app_data_ref::<Publisher>()
        .map(|publisher| Arc::clone(&publisher.0));
    let Some(publish) = publish else { return };
    let report = serde_json::json!({
        "type": "event",
        "from": "lua-executor",
        "ts": crate::newtypes::Timestamp::now().to_iso8601(),
        "body": { "kind": HANDLER_FAILED, "message": bounded(error.to_string()) },
    });
    if let Err(error) = publish(lua, report.to_string()) {
        tracing::error!(%error, "could not publish the Lua callback error");
    }
}

/// As [`raised`], for a callback given one bus row. A reader that fails on a
/// report is only logged: reporting it would feed the same reader again.
pub(crate) fn raised_for_row(lua: &Lua, callback: &str, error: &mlua::Error, payload: &str) {
    if super::bindings::bus::extract_body_kind(payload).as_deref() == Some(HANDLER_FAILED) {
        tracing::error!(%error, callback, "Lua callback raised on a callback error report");
    } else {
        raised(lua, callback, error);
    }
}

fn bounded(mut message: String) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_is_clipped_between_characters() {
        let start = "x".repeat(MESSAGE_BYTES - 1);
        assert_eq!(bounded(format!("{start}é")), format!("{start}{CLIPPED}"));
        assert_eq!(bounded("short é".into()), "short é");
    }
}
