-- A resume hands every saved row to several folds, and most of a session is
-- streaming and workflow progress that none of them rebuilds anything from.
-- Those rows must not be copied: that work would grow with everything the
-- session ever did, and with every time it was opened.
local json_copy = require("nefor.json_copy")
local copy, copies = json_copy.copy, 0
json_copy.copy = function(...)
  copies = copies + 1
  return copy(...)
end
for _, name in ipairs { "core.json_decode", "core.event" } do package.loaded[name] = nil end

local manager = require("libs.conversation-manager.runtime")
local cold_open = require("frontend.cold_open")
local session = { session_id = "s", producer_id = "p", resume_id = "r", from_resume = true }
local function envelope(from, kind, body)
  body = body or {}
  body.kind = kind
  return { type = "event", from = from, body = body }
end
local function control(kind, extra)
  local body = {}
  for key, value in pairs(session) do body[key] = value end
  for key, value in pairs(extra or {}) do body[key] = value end
  return envelope("sessions", kind, body)
end
local json_null = nefor.json.decode("null")

local function open(saved)
  local rows = {}
  for i, item in ipairs(saved) do
    rows[i] = { origin = "step", payload = nefor.json.encode(item), historical = true }
  end
  local before = copies
  assert(manager.validate_import(rows))
  assert(cold_open.prepare(rows, control("sessions.session_start"),
    control("sessions.resume_done", { replayed = #rows }), json_null))
  local history = require("libs.provider-history").new { import_opening = "r" }
  local reader = manager.build { read_imported = true, resume_id = "r", emit = function() end }
  for _, row in ipairs(rows) do
    history.observe(row)
    reader.receive_msg(row)
  end
  assert(history.fault() == nil)
  return copies - before
end

local progress = {
  envelope("mag", "mag.loaded", { artifact = { program = {} } }),
  envelope("mag", "mag.hello", { factory_contracts = {} }),
  envelope("mag", "mag.firing", { arrivals = {} }),
  envelope("mag", "mag.arrival", { value = {} }),
  envelope("tool-gate", "tool.register", { tools = {} }),
  envelope("conversation-manager", "conversation.projection.delta", { change = {} }),
  envelope("mock", "conversation.provider.event.reported", { event = "text_delta" }),
  envelope("lead", "conversation.fact.append", { fact = { kind = "created", conversation_id = "c" } }),
  envelope("tool-gate", "tool.result", { id = "call", output = "text" }),
}
assert(open(progress) == 0, "rows nothing is rebuilt from are not copied")

local created = envelope("conversation-manager", "conversation.fact.recorded", {
  event = { kind = "created", conversation_id = "c", event_id = "created", sequence = 1 },
})
assert(open { created } >= 4, "each fold owns the facts it keeps")
