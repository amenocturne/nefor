//! Typed errors for the Lua embedding layer.

use std::path::PathBuf;

/// `file:line(:col)` location inside a Lua chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuaSourceLocation {
    /// Chunk path or synthetic chunk name passed when loading.
    pub file: PathBuf,
    /// 1-based line number reported by Lua.
    pub line: u32,
    /// 1-based column number when supplied by callers; `location_from_mlua` leaves this `None`.
    pub col: Option<u32>,
}

impl std::fmt::Display for LuaSourceLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.col {
            Some(col) => write!(f, "{}:{}:{}", self.file.display(), self.line, col),
            None => write!(f, "{}:{}", self.file.display(), self.line),
        }
    }
}

/// Errors produced by the Lua embedding layer.
///
/// [`LuaError::classify_runtime_error`] maps selected binding runtime errors
/// into typed variants (`InvalidEventName`, `MissingHandler`) and falls back
/// to [`LuaError::Other`].
#[derive(Debug, thiserror::Error)]
pub enum LuaError {
    /// Failed to initialize the Lua VM or install the `nefor` global table.
    #[error("failed to initialize Lua VM: {0}")]
    VmInit(#[source] mlua::Error),

    /// Reading `init.lua` from disk failed; callers include the path when formatting.
    #[error("failed to read init.lua: {0}")]
    InitLuaRead(#[source] std::io::Error),

    /// `init.lua` executed but raised a Lua error. `location` is `Some` when
    /// mlua's error message parsed into file:line; `None` for mechanically-
    /// raised errors (e.g., stack overflow) that don't carry a location.
    #[error("init.lua execution failed{}: {source}",
        .location.as_ref().map(|l| format!(" at {l}")).unwrap_or_default())]
    InitLuaExec {
        #[source]
        source: mlua::Error,
        location: Option<LuaSourceLocation>,
    },

    /// A Lua caller passed a malformed event name to `nefor.events.on` or
    /// `nefor.events.emit`.
    #[error("invalid event name {got:?}: {reason}")]
    InvalidEventName {
        // Include the rejected name to help locate the failing handler registration.
        got: String,
        reason: String,
    },

    /// A Lua caller passed something other than a function where a handler
    /// was expected (`nefor.events.on(name, nil)`, etc.).
    #[error("missing handler for {kind}: expected a Lua function")]
    MissingHandler {
        /// The API surface that rejected the call, e.g. `"nefor.events.on"`.
        kind: &'static str,
    },

    /// `init.lua` loaded without defining a global `dispatch` function.
    #[error("init.lua did not define a global `dispatch` function (required)")]
    DispatchMissing,

    /// [`crate::lua::LuaHost::invoke_dispatch`] was called before
    /// [`crate::lua::LuaHost::cache_dispatch`].
    #[error("dispatch function not cached (call cache_dispatch after load_init)")]
    DispatchNotCached,

    /// Unclassified `mlua` error.
    #[error(transparent)]
    Other(mlua::Error),
}

impl From<mlua::Error> for LuaError {
    fn from(err: mlua::Error) -> Self {
        LuaError::Other(err)
    }
}

impl LuaError {
    /// Extract a `file:line` location from an `mlua` runtime or syntax error
    /// message (`[string "..."]:LINE:` or `<chunk_file>:LINE:`).
    pub(crate) fn location_from_mlua(
        err: &mlua::Error,
        chunk_file: &std::path::Path,
    ) -> Option<LuaSourceLocation> {
        let msg = match err {
            mlua::Error::RuntimeError(m) | mlua::Error::SyntaxError { message: m, .. } => {
                m.as_str()
            }
            _ => return None,
        };
        parse_line(msg, chunk_file)
    }

    /// Map known binding `mlua::Error::RuntimeError` messages into typed
    /// [`LuaError`] variants, falling back to [`LuaError::Other`].
    pub fn classify_runtime_error(err: mlua::Error) -> LuaError {
        let msg = match &err {
            mlua::Error::RuntimeError(m) => m.clone(),
            _ => return LuaError::Other(err),
        };

        if msg.contains("name must be a non-empty string") {
            return LuaError::InvalidEventName {
                got: "".to_string(),
                reason: "empty string".to_string(),
            };
        }
        if msg.contains("name must be a string") || msg.contains("name too long") {
            return LuaError::InvalidEventName {
                got: "<non-string or too long>".to_string(),
                reason: msg,
            };
        }
        if msg.contains("handler must be a function") {
            return LuaError::MissingHandler {
                kind: "nefor.events.on",
            };
        }

        LuaError::Other(err)
    }
}

fn parse_line(msg: &str, chunk_file: &std::path::Path) -> Option<LuaSourceLocation> {
    if let Some(rest) = msg.strip_prefix("[string \"") {
        if let Some((_name, tail)) = rest.split_once("\"]:") {
            if let Some((line_str, _)) = tail.split_once(':') {
                if let Ok(line) = line_str.trim().parse::<u32>() {
                    return Some(LuaSourceLocation {
                        file: chunk_file.to_path_buf(),
                        line,
                        col: None,
                    });
                }
            }
        }
    }
    let path_str = chunk_file.display().to_string();
    if let Some(after) = msg.find(&path_str) {
        let tail = &msg[after + path_str.len()..];
        if let Some(rest) = tail.strip_prefix(':') {
            if let Some((line_str, _)) = rest.split_once(':') {
                if let Ok(line) = line_str.trim().parse::<u32>() {
                    return Some(LuaSourceLocation {
                        file: chunk_file.to_path_buf(),
                        line,
                        col: None,
                    });
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_string_chunk_form() {
        let msg = r#"[string "init.lua"]:7: attempt to call a nil value"#;
        let loc = parse_line(msg, &PathBuf::from("/tmp/init.lua")).expect("parse ok");
        assert_eq!(loc.line, 7);
        assert_eq!(loc.file, PathBuf::from("/tmp/init.lua"));
    }

    #[test]
    fn parse_named_chunk_form() {
        let msg = "/tmp/init.lua:12: bad argument #1";
        let loc = parse_line(msg, &PathBuf::from("/tmp/init.lua")).expect("parse ok");
        assert_eq!(loc.line, 12);
    }

    #[test]
    fn parse_unknown_form_returns_none() {
        assert!(parse_line("something else entirely", &PathBuf::from("/tmp/x")).is_none());
    }

    #[test]
    fn display_location_without_col() {
        let loc = LuaSourceLocation {
            file: PathBuf::from("/x/init.lua"),
            line: 3,
            col: None,
        };
        assert_eq!(format!("{loc}"), "/x/init.lua:3");
    }

    #[test]
    fn display_location_with_col() {
        let loc = LuaSourceLocation {
            file: PathBuf::from("/x/init.lua"),
            line: 3,
            col: Some(9),
        };
        assert_eq!(format!("{loc}"), "/x/init.lua:3:9");
    }

    #[test]
    fn classify_empty_name_maps_to_invalid_event_name() {
        let err =
            mlua::Error::runtime("nefor.events.on: name must be a non-empty string (got \"\")");
        let classified = LuaError::classify_runtime_error(err);
        assert!(matches!(classified, LuaError::InvalidEventName { .. }));
    }

    #[test]
    fn classify_handler_message_maps_to_missing_handler() {
        let err = mlua::Error::runtime("nefor.events.on: handler must be a function (got nil)");
        let classified = LuaError::classify_runtime_error(err);
        assert!(matches!(
            classified,
            LuaError::MissingHandler {
                kind: "nefor.events.on"
            }
        ));
    }

    #[test]
    fn classify_unknown_message_falls_through_to_other() {
        let err = mlua::Error::runtime("some unrelated error");
        let classified = LuaError::classify_runtime_error(err);
        assert!(matches!(classified, LuaError::Other(_)));
    }
}
