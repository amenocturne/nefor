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

do -- Most of a session is streaming and progress that nothing is rebuilt from. It isn't
  -- copied, or opening a session would get slower with everything it ever did.
  local manager = require("libs.conversation-manager.runtime")
  local function open(saved)
    local rows = {}
    for i, item in ipairs(saved) do
      local from, kind, body = table.unpack(item)
      body.kind = kind
      rows[i] = { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
    end
    local before = copies
    assert(manager.validate_import(rows))
    assert(require("frontend.saved_session").prepare(rows, "s", "tool-gate"))
    local history = require("libs.provider-history").new()
    for _, row in ipairs(rows) do history.observe(row, true) end
    manager.build({ emit = function() end }).read_old(rows, #rows)
    eq(history.fault(), nil)
    return copies - before
  end
  eq(open {
    { "agentic-loop", "mag.execute", { principal = "lead", artifact = { program = {} } } },
    { "mag", "mag.arrival", { value = {} } },
    { "tool-gate", "tool.register", { tools = {} } },
    { "conversation-manager", "conversation.projection.delta", { change = {} } },
    { "mock", "conversation.provider.event.reported", { event = "text_delta" } },
    { "lead", "conversation.fact.append", { fact = { kind = "created", conversation_id = "c" } } },
    { "tool-gate", "tool.result", { id = "call", output = "text" } },
  }, 0)
  assert(open { { "conversation-manager", "conversation.fact.recorded",
    { event = { kind = "created", conversation_id = "c", event_id = "created", sequence = 1 } } } } >= 4, "each keeps its own copy of a fact")
  for _, row in ipairs(parsed) do
    eq(row.value, decode(row.payload), "one reader changed what the next one reads")
  end
end
