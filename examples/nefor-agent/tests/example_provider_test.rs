//! The agent's providers, with an ordinary Lua table in place of a plugin, or with a plugin
//! whose program is played by the test.

use std::path::Path;

use mlua::Lua;

/// `_test.sent()` returns what was published since the last call: `from`, `kind` and `body`.
const ENGINE: &str = r#"
local sent = {}
nefor.log = setmetatable({}, { __index = function() return function() end end })
nefor.bus = { on_event = function() end }
nefor.engine = {
  now = function() return "2026-05-07T00:00:00.000Z" end,
  send = function(payload)
    local message = nefor.json.decode(payload)
    sent[#sent + 1] = { from = message.from, kind = message.body.kind, body = message.body }
  end,
}
_test = { sent = function()
  local new = sent
  sent = {}
  return new
end }
"#;

fn run(file: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let folders = [
        "examples/nefor-agent/?.lua",
        "examples/nefor-agent/?/init.lua",
        "lua/?.lua",
        "lua/?/init.lua",
        "plugins/openai/lua/?/init.lua",
        "plugins/chatgpt/lua/?/init.lua",
    ]
    .map(|folder| root.join(folder).display().to_string());
    lua.load(format!(
        "package.path = {:?}; NEFOR_CONFIG_DIR = {:?}",
        folders.join(";"),
        root.join("examples/nefor-agent")
    ))
    .exec()
    .unwrap();
    lua.load(ENGINE).exec().unwrap();
    let path = root.join("tests/lua").join(file);
    lua.load(std::fs::read_to_string(&path).unwrap())
        .set_name(path.display().to_string())
        .exec()
        .unwrap();
}

#[test]
fn an_openai_provider_of_the_agent_can_be_an_ordinary_table() {
    run("nefor-agent/openai_test.lua");
}

#[test]
fn a_chatgpt_provider_of_the_agent_can_be_an_ordinary_table() {
    run("nefor-agent/chatgpt_test.lua");
}

#[test]
fn a_provider_counts_what_its_accounts_have_used() {
    run("nefor-agent/provider_accounts_test.lua");
}

#[test]
fn a_provider_request_carries_one_history_and_its_media_once_after_rewind() {
    run("provider_wire_test.lua");
}
