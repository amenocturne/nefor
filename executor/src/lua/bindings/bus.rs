//! `nefor.bus`: functions that get the rows of the log, each in order.

use mlua::{Function, Lua, Table, Value};

use super::super::{
    callback_error::raised_for_row,
    host::{host, host_mut},
};
use crate::log_entry::LogEntry;

#[derive(Clone)]
pub(crate) struct Reader {
    /// The kinds it wants. Without one it gets every row, with its position.
    kinds: Option<Kinds>,
    handler: Function,
    /// How many rows it has passed.
    passed: usize,
}

#[derive(Clone)]
enum Kinds {
    One(String),
    StartingWith(String),
}

impl Kinds {
    /// A star has a meaning only at the end.
    fn new(pattern: &str) -> Self {
        match pattern.strip_suffix('*') {
            Some(start) => Self::StartingWith(start.into()),
            None => Self::One(pattern.into()),
        }
    }

    fn has(&self, kind: &str) -> bool {
        match self {
            Self::One(one) => kind == one,
            Self::StartingWith(start) => kind.starts_with(start),
        }
    }
}

pub(crate) fn install(lua: &Lua, nefor: &Table) -> mlua::Result<()> {
    let bus = lua.create_table()?;
    bus.set("on_event", lua.create_function(on_event)?)?;
    bus.set("on_entry", lua.create_function(on_entry)?)?;
    nefor.set("bus", bus)
}

fn on_event(lua: &Lua, (pattern, handler): (Value, Value)) -> mlua::Result<()> {
    let wrong = |what: &str, value: &Value| {
        let got = value.type_name();
        mlua::Error::runtime(format!("nefor.bus.on_event: {what} (got {got})"))
    };
    let Value::String(pattern) = pattern else {
        return Err(wrong("pattern must be a string", &pattern));
    };
    let Value::Function(handler) = handler else {
        return Err(wrong("handler must be a function", &handler));
    };
    let kinds = Kinds::new(&pattern.to_str()?);
    let mut host = host_mut(lua)?;
    let passed = host.log_end;
    host.readers.push(Reader {
        kinds: Some(kinds),
        handler,
        passed,
    });
    Ok(())
}

/// Returns the length of the log, so the reader can tell old rows from new ones.
fn on_entry(lua: &Lua, (handler, from): (Function, Option<usize>)) -> mlua::Result<usize> {
    let mut host = host_mut(lua)?;
    let log_end = host.log_end;
    let passed = match from {
        None => log_end,
        Some(0) => return Err(mlua::Error::runtime("bus positions start at 1")),
        Some(position) => position - 1,
    };
    host.readers.push(Reader {
        kinds: None,
        handler,
        passed,
    });
    Ok(log_end)
}

/// Whether some reader has not seen all these rows.
pub(crate) fn has_unread(lua: &Lua, rows: &[LogEntry]) -> mlua::Result<bool> {
    let end = rows.len();
    Ok(host(lua)?.readers.iter().any(|reader| reader.passed < end))
}

/// Give each reader the rows it has not seen, a row to all readers before the
/// next row.
pub(crate) fn read_rows(lua: &Lua, rows: &[LogEntry]) -> mlua::Result<()> {
    // They count as passed before the handlers run: an error does not bring a
    // row back, and a reader added meanwhile starts by itself, later.
    let readers: Vec<Reader> = host_mut(lua)?
        .readers
        .iter_mut()
        .filter(|reader| reader.passed < rows.len())
        .map(|reader| {
            let unread = reader.clone();
            reader.passed = rows.len();
            unread
        })
        .collect();
    let Some(start) = readers.iter().map(|reader| reader.passed).min() else {
        return Ok(());
    };
    let kinds_matter = readers.iter().any(|reader| reader.kinds.is_some());
    for (index, row) in rows.iter().enumerate().skip(start) {
        let kind = kinds_matter.then(|| kind_of(&row.payload)).flatten();
        // Each reader gets a table of its own, but the text is copied into Lua
        // once.
        let mut payload = None;
        for reader in &readers {
            let wanted = match (&reader.kinds, &kind) {
                (None, _) => true,
                (Some(kinds), Some(kind)) => kinds.has(kind),
                (Some(_), None) => false,
            };
            if index < reader.passed || !wanted {
                continue;
            }
            let payload = match &payload {
                Some(payload) => payload,
                None => payload.insert(lua.create_string(&row.payload)?),
            };
            let entry = to_table(lua, row, payload)?;
            let result = match reader.kinds {
                Some(_) => reader.handler.call::<()>(entry),
                None => reader.handler.call::<()>((entry, index + 1)),
            };
            if let Err(error) = result {
                raised_for_row(lua, "bus subscription", &error, &row.payload);
            }
        }
    }
    Ok(())
}

fn to_table(lua: &Lua, row: &LogEntry, payload: &mlua::String) -> mlua::Result<Table> {
    let entry = lua.create_table()?;
    entry.set("ts", row.ts.as_str())?;
    entry.set("origin", row.origin.as_str())?;
    entry.set("target", row.target.as_ref().map(|name| name.as_str()))?;
    entry.set("payload", payload)?;
    Ok(entry)
}

/// The `body.kind` of a message, if the row is one.
pub(crate) fn kind_of(payload: &str) -> Option<String> {
    // Reads past the rest without keeping it.
    #[derive(serde::Deserialize)]
    struct Envelope {
        body: Option<Body>,
    }
    #[derive(serde::Deserialize)]
    struct Body {
        kind: Option<serde_json::Value>,
    }
    let envelope: Envelope = serde_json::from_str(payload).ok()?;
    match envelope.body?.kind? {
        serde_json::Value::String(kind) => Some(kind),
        _ => None,
    }
}
