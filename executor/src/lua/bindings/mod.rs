//! Install the `nefor.*` API used by the composition in an executor-owned Lua VM.

pub mod bus;
pub mod engine;
mod exec;
pub mod fs;
pub mod json;
pub mod plugins;
pub mod process;
mod unix_lines;

pub use engine::{CooperativeTasks, SendTarget};
pub use exec::install_exec;
pub use fs::install_fs;
pub use json::install_json;
pub use process::install_process;

use mlua::{Lua, Table, Value};

/// Install `nefor.log.{debug, info, warn, error}` onto `nefor_tbl`.
pub fn install_log(lua: &Lua, nefor_tbl: &Table) -> mlua::Result<()> {
    let log = lua.create_table()?;
    log.set(
        "debug",
        lua.create_function(|_, a: LogArgs| {
            tracing::debug!(target: "nefor::lua", "{}{}", a.msg, a.fields);
            Ok(())
        })?,
    )?;
    log.set(
        "info",
        lua.create_function(|_, a: LogArgs| {
            tracing::info!(target: "nefor::lua", "{}{}", a.msg, a.fields);
            Ok(())
        })?,
    )?;
    log.set(
        "warn",
        lua.create_function(|_, a: LogArgs| {
            tracing::warn!(target: "nefor::lua", "{}{}", a.msg, a.fields);
            Ok(())
        })?,
    )?;
    log.set(
        "error",
        lua.create_function(|_, a: LogArgs| {
            tracing::error!(target: "nefor::lua", "{}{}", a.msg, a.fields);
            Ok(())
        })?,
    )?;
    nefor_tbl.set("log", log)?;
    Ok(())
}

struct LogArgs {
    msg: String,
    fields: String,
}

impl mlua::FromLuaMulti for LogArgs {
    fn from_lua_multi(mut values: mlua::MultiValue, lua: &Lua) -> mlua::Result<Self> {
        let msg_val = values.pop_front().unwrap_or(Value::Nil);
        let msg = match msg_val {
            Value::String(s) => s.to_str()?.to_owned(),
            Value::Nil => {
                return Err(mlua::Error::runtime(
                    "nefor.log.<level>: missing message (first argument must be a string)",
                ));
            }
            other => other
                .to_string()
                .unwrap_or_else(|_| format!("<{}>", other.type_name())),
        };

        let fields_val = values.pop_front().unwrap_or(Value::Nil);
        let fields = match fields_val {
            Value::Nil => String::new(),
            Value::Table(t) => format_fields(lua, &t)?,
            other => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.log.<level>: fields must be a table or nil (got {})",
                    other.type_name(),
                )));
            }
        };

        Ok(LogArgs { msg, fields })
    }
}

fn format_fields(_lua: &Lua, t: &Table) -> mlua::Result<String> {
    let mut out = String::new();
    let mut first = true;
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if first {
            out.push_str(" [");
            first = false;
        } else {
            out.push_str(", ");
        }
        let k_str = value_to_display_str(&k);
        let v_str = value_to_display_str(&v);
        out.push_str(&k_str);
        out.push('=');
        out.push_str(&v_str);
    }
    if !first {
        out.push(']');
    }
    Ok(out)
}

fn value_to_display_str(v: &Value) -> String {
    match v {
        Value::Nil => "nil".to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s
            .to_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "<bad utf8>".into()),
        other => other
            .to_string()
            .unwrap_or_else(|_| format!("<{}>", other.type_name())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Lua {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        install_log(&lua, &nefor).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        lua
    }

    #[test]
    fn log_info_with_fields_does_not_error() {
        let lua = setup();
        lua.load(
            r#"
            nefor.log.debug("debug msg")
            nefor.log.info("info msg", { user = "alice", count = 3 })
            nefor.log.warn("warn msg", { ok = true })
            nefor.log.error("error msg")
            "#,
        )
        .exec()
        .expect("all log calls should succeed");
    }

    #[test]
    fn log_with_non_table_fields_errors() {
        let lua = setup();
        let err = lua
            .load(r#"nefor.log.info("msg", 123)"#)
            .exec()
            .expect_err("non-table fields should error");
        assert!(err.to_string().contains("must be a table or nil"));
    }

    #[test]
    fn log_with_no_message_errors() {
        let lua = setup();
        let err = lua
            .load(r#"nefor.log.info()"#)
            .exec()
            .expect_err("missing message should error");
        assert!(err.to_string().contains("missing message"));
    }
}
