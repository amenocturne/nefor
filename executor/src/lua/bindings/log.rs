//! `nefor.log`: lines in the engine's log, each with a table of fields.

use mlua::{Lua, Table, Value};

pub fn install_log(lua: &Lua, nefor: &Table) -> mlua::Result<()> {
    let log = lua.create_table()?;
    macro_rules! level {
        ($name:ident) => {
            log.set(
                stringify!($name),
                lua.create_function(|_, line: LogLine| {
                    tracing::$name!(target: "nefor::lua", "{}{}", line.message, line.fields);
                    Ok(())
                })?,
            )?;
        };
    }
    level!(debug);
    level!(info);
    level!(warn);
    level!(error);
    nefor.set("log", log)
}

struct LogLine {
    message: String,
    fields: String,
}

impl mlua::FromLuaMulti for LogLine {
    fn from_lua_multi(mut values: mlua::MultiValue, _: &Lua) -> mlua::Result<Self> {
        let message = match values.pop_front().unwrap_or(Value::Nil) {
            Value::Nil => {
                return Err(mlua::Error::runtime(
                    "nefor.log.<level>: missing message (first argument must be a string)",
                ));
            }
            // Text that is no UTF-8 is a mistake here; in a field it is not.
            Value::String(text) => text.to_str()?.to_owned(),
            other => display(&other),
        };
        let fields = match values.pop_front().unwrap_or(Value::Nil) {
            Value::Nil => String::new(),
            Value::Table(fields) => list(&fields)?,
            other => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.log.<level>: fields must be a table or nil (got {})",
                    other.type_name(),
                )));
            }
        };
        Ok(Self { message, fields })
    }
}

/// ` [name=value, name=value]`, or nothing for an empty table.
fn list(fields: &Table) -> mlua::Result<String> {
    let mut all = Vec::new();
    for pair in fields.pairs::<Value, Value>() {
        let (name, value) = pair?;
        all.push(format!("{}={}", display(&name), display(&value)));
    }
    Ok(match all.as_slice() {
        [] => String::new(),
        all => format!(" [{}]", all.join(", ")),
    })
}

fn display(value: &Value) -> String {
    value
        .to_string()
        .unwrap_or_else(|_| format!("<{}>", value.type_name()))
}
