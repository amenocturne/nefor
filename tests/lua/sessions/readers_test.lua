-- A saved session is read by several parts of nefor, one after the other.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local eq, json = T.eq, nefor.json
local json_copy = require("nefor.json_copy")

local copy, copies = json_copy.copy, 0
json_copy.copy = function(...)
  copies = copies + 1
  return copy(...)
end
local decode, parsed = json.decode, {}
json.decode = function(payload)
  local value, err = decode(payload)
  parsed[#parsed + 1] = { payload = payload, value = value }
  return value, err
end

do -- a reader that asks for its own copy can change it; the text is parsed once
  local own = require("core.json_decode").owned
  local payload = '{"body":{"kind":"x","list":[],"none":null}}'
  for _ = 1, 3 do
    local value = own(payload)
    eq(value, decode(payload))
    value.body.kind = "changed"
  end
  eq(#parsed, 1)
  eq({ own("{"), (select(2, own("{")) ~= nil) }, { nil, true })
end

do -- Nothing is rebuilt from the progress of tools and workflows, which is most of what the bus
  -- says. It isn't copied, or opening a session would get slower with everything it ever did.
  local histories = require("libs.conversation-history")
  local saved_session = require("frontend.saved_session")
  local function open(saved)
    local rows = {}
    for i, item in ipairs(saved) do
      local from, kind, body = table.unpack(item)
      body.kind = kind
      rows[i] = { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
    end
    local before = copies
    local can_open = saved_session.check(rows)
    assert(saved_session.prepare(rows, "s"))
    local history = histories.new()
    for _, row in ipairs(rows) do histories.observe(history, require("core.json_decode").shared(row.payload).body) end
    return copies - before, can_open
  end
  eq({ open {
    { "lead", "mag.execute", { principal = "lead", artifact = { program = {} } } },
    { "mag", "mag.arrival", { value = {} } },
    { "tool-gate", "tool.register", { tools = {} } },
    { "tool-gate", "tool.result", { id = "call", output = "text" } },
  } }, { 0, nil })
  local _, can_open = open {
    { "mag-llm", "conversation.opened", { conversation_id = "c", run_id = "lead", principal = "lead", system = "s" } },
    { "mag-llm", "conversation.provider.invoke",
      { conversation_id = "c", request_id = "r", messages = { { role = "user", content = "hello" } } } },
    { "mock", "conversation.provider.event", { conversation_id = "c", request_id = "r", event = "completed",
      message = { role = "assistant", content = "", tool_calls = { { id = "a", name = "read", arguments = "{" } } } } },
    { "sessions", "sessions.session_start", {} },
  }
  assert(can_open)
  for _, row in ipairs(parsed) do
    eq(row.value, decode(row.payload), "one reader changed what the next one reads")
  end
end
