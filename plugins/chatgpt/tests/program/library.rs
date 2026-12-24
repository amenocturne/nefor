//! lua/chatgpt/init.lua and the program understand each other.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use serde_json::json;

use crate::program::{completed, gives, made, one_at_a_time, says, whole, Service};

/// `nefor` with what the library uses of it. A program that it spawns is real, with its login
/// in `folder`, and `next()` passes on the next line that it writes.
fn nefor(lua: &Lua, folder: &std::path::Path) -> mlua::Result<(Table, Function)> {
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
    let folder = folder.to_owned();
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
        lua.create_function(move |lua, command: Vec<String>| {
            let mut program = Command::new(&command[0]);
            program
                .args(&command[1..])
                .envs([("NEFOR_DATA_DIR", &folder)])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let mut child = one_at_a_time(|| program.spawn())?;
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
    let folder = tempfile::tempdir().unwrap();
    let lua = Lua::new();
    let (nefor, next) = nefor(&lua, folder.path()).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = root.join("plugins/chatgpt/lua/chatgpt/init.lua");
    let library: Table = lua
        .load(std::fs::read_to_string(&file).unwrap())
        .call(("chatgpt", file.to_str().unwrap()))
        .unwrap();
    lua.globals().set("chatgpt", library).unwrap();
    lua.globals().set("next_line", next).unwrap();
    let heard: Table = lua
        .load(
            r#"
        local program, address = ...
        local heard = { accounts = {} }
        local client = chatgpt.start { program = program, base_url = address, model = "small", token = "sesame",
          name = "lab", response_headers_timeout_ms = 60000, stream_idle_timeout_ms = 60000,
          on_account = function(account) table.insert(heard.accounts, account.state) end }
        local talk = { messages = { { role = "user", content = "hi" } }, conversation = "talk",
          options = { service_tier = "fast" }, reasoning_effort = "high" }
        client:compact(talk, function(made)
          talk.shortened = { checkpoint = made.checkpoint, messages = {} }
          client:stream(talk, function(event) if event.kind == "completed" then heard.answer = event.text end end)
        end)
        client:models(function(list) heard.models = list.models end)
        client:limits(function(limits) heard.plan = limits.plan end)
        client:web_open({ url = "https://a.org", line = 3 }, function(found) heard.found = found.text end)
        client:generate_image({ prompt = "a whale" }, function(made) heard.image = made.base64 end)
        return heard
    "#,
        )
        .call((env!("CARGO_BIN_EXE_chatgpt-provider"), service.address()))
        .unwrap();

    let sealed = json!({"type": "compaction", "encrypted_content": "sealed"});
    let lines = |count: u32| {
        let read = format!("for _ = 1, {count} do next_line() end");
        lua.load(read).exec().unwrap();
    };
    for _ in 0..5 {
        let mut asked = service.asked().await;
        assert_eq!(asked.header("authorization"), Some("Bearer sesame"));
        let (_, page) = asked.line().split_once(' ').unwrap();
        let answer = match page.split('?').next().unwrap() {
            "/responses" => whole(&[made(0, sealed.clone()), completed()]),
            "/models" => gives(
                json!({"models": [{"slug": "small", "context_window": 5}, {"slug": "unheard-of"}]}),
            ),
            "/usage" => gives(json!({"plan_type": "plus"})),
            "/alpha/search" => {
                let commands = json!({"open": [{"ref_id": "https://a.org", "lineno": 3}]});
                assert_eq!(asked.json()["commands"], commands);
                gives(json!({"output": "Found."}))
            }
            "/images/generations" => gives(json!({"data": [{"b64_json": "aW1hZ2U="}]})),
            other => panic!("{other}"),
        };
        asked.answer(&answer).await;
    }
    // Ready, the account before and with the token, and five ends.
    lines(8);
    let mut asked = service.asked().await;
    let body = asked.json();
    assert_eq!(body["input"], json!([sealed]));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["service_tier"], "priority");
    asked.answer(&says("Hello.")).await;
    // A piece of text, the usage, and the end.
    lines(3);
    let heard: serde_json::Value = lua.from_value(Value::Table(heard)).unwrap();
    let expected = json!({
        "accounts": ["login_required", "connected"], "answer": "Hello.",
        "models": ["small"], "plan": "plus", "found": "Found.", "image": "aW1hZ2U=",
    });
    assert_eq!(heard, expected);
}
