//! lua/openai/init.lua and the program understand each other.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use serde_json::json;

use crate::program::{http, says, Answer, Service};

/// `nefor` with what the library uses of it. A program that it spawns is real, and `next()`
/// passes on the next line that it writes.
fn nefor(lua: &Lua) -> mlua::Result<(Table, Function)> {
    let json = lua.create_table()?;
    json.set(
        "encode",
        lua.create_function(|lua, value: Value| {
            serde_json::to_string(&lua.from_value::<serde_json::Value>(value)?)
                .map_err(mlua::Error::external)
        })?,
    )?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            lua.to_value(
                &serde_json::from_str::<serde_json::Value>(&text).map_err(mlua::Error::external)?,
            )
        })?,
    )?;
    json.set(
        "mark_array",
        lua.create_function(|lua, list: Table| {
            list.set_metatable(Some(lua.array_metatable()));
            Ok(list)
        })?,
    )?;
    json.set(
        "is_array",
        lua.create_function(|_, list: Table| Ok(list.raw_len() > 0))?,
    )?;
    lua.load(
        r#"
        local json, start = ...
        local read, on_stdout
        return { json = json, spawn = function(options)
          local write
          write, read = start(options.command)
          on_stdout = options.on_stdout
          return { write = function(_, line) write(line); return true end }
        end }, function() on_stdout(read()) end
    "#,
    )
    .call((
        json,
        lua.create_function(|lua, command: Vec<String>| {
            let mut child = Command::new(&command[0])
                .args(&command[1..])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut stdin = child.stdin.take().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            let write =
                lua.create_function_mut(move |_, line: String| Ok(writeln!(stdin, "{line}")?))?;
            let read = lua.create_function_mut(move |_, ()| Ok(stdout.next().transpose()?))?;
            Ok((write, read))
        })?,
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_library_and_the_program_understand_each_other() {
    let service = Service::start().await;
    let lua = Lua::new();
    let (nefor, next) = nefor(&lua).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = root.join("plugins/openai/lua/openai/init.lua");
    let library: Table = lua
        .load(std::fs::read_to_string(&file).unwrap())
        .call(("openai", file.to_str().unwrap()))
        .unwrap();
    lua.globals().set("openai", library).unwrap();
    lua.globals().set("next_line", next).unwrap();
    let heard: Table = lua.load(r#"
        local program, address = ...
        local heard = {}
        local model = openai.start { program = program, base_url = address .. "/v1", model = "small", key = "sesame",
          name = "lab", arguments = { "--auth-header", "Its-Header" } }
        model:ask({ system = "Be kind.", messages = { { role = "user", content = "hi" } } }, function(answer, err)
          heard.answer, heard.err = answer, err
        end)
        model:models(function(list) heard.models = list.models end)
        return heard
    "#).call((env!("CARGO_BIN_EXE_openai-provider"), service.address())).unwrap();

    for _ in 0..2 {
        let mut asked = service.asked().await;
        assert!(asked.head.contains("its-header: sesame"), "{}", asked.head);
        if asked.body.is_empty() {
            asked
                .answer(&Answer::Whole(http(
                    "200 OK",
                    r#"{"data": [{"id": "small"}]}"#,
                )))
                .await;
            continue;
        }
        assert_eq!(
            asked.json()["messages"],
            json!([
            {"role": "system", "content": "Be kind."}, {"role": "user", "content": "hi"}])
        );
        asked.answer(&Answer::Whole(says(" Hello. "))).await;
    }
    // Ready, a piece of text, the end of the answer, and the list.
    lua.load("for _ = 1, 4 do next_line() end").exec().unwrap();
    let heard: serde_json::Value = lua.from_value(Value::Table(heard)).unwrap();
    assert_eq!(heard, json!({"answer": "Hello.", "models": ["small"]}));
}
