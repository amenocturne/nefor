local protocol = require("nefor.conversation_protocol")
local runtime = require("libs.conversation-manager.runtime")
local json = nefor.json
-- The Rust host owns a unique data directory per test invocation.
local path = assert(nefor.fs.data_root()) .. "/inspection-advertised-output.txt"
assert(not nefor.fs.exists(path))
local data = "body-not-in-preview • " .. string.rep("large", 8192)
local file = assert(io.open(path, "wb"))
assert(file:write(data)); assert(file:close())
assert(nefor.fs.exists(path))
local preview = "provider bytes only • café"
local out, retained, serial = {}, {}, 0
local manager = runtime.build {
  inspector_transport = {
    take_request = function(_, env) return env.body.request, "test-opening" end,
    publish_reply = function(reply, opening)
      assert(opening == "test-opening")
      out[#out + 1] = reply
    end,
  },
  now = function() return "at" end, emit = function(payload)
    local body = json.decode(payload).body
    out[#out + 1] = body
    if body.kind == protocol.fact_recorded.kind then retained[#retained + 1] = payload end
  end,
}
local function receive(body)
  manager.receive_msg { origin = "step", payload = json.encode { type = "event", from = "fixture", body = body } }
end
local function append(kind, fields)
  serial = serial + 1
  fields.kind, fields.event_id, fields.conversation_id = kind, "evt-" .. serial, "c"
  receive(protocol.fact_append { fact = fields })
  assert(out[#out-1].kind == protocol.fact_recorded.kind, json.encode(out[#out]))
end
append("created", { provenance = { provider = "mock", model = "offline" } })
append("message_started", { message_id = "assistant", role = "assistant" })
append("tool_exchange_started", { message_id = "assistant", exchange_id = "read" })
append("tool_call_completed", { exchange_id = "read", call = { id = "call", name = "read_file", arguments = {} } })
append("message_completed", { message_id = "assistant" })
append("message_started", { message_id = "result", role = "tool", tool_call_id = "call" })
append("tool_result_recorded", { exchange_id = "read", allocation = "continuation",
  result = preview, full_tool_output_path = path })
append("message_completed", { message_id = "result" })
local function lookup(id, unavailable)
  local n = #out
  receive(protocol.inspector_request_pending { request = protocol.tool_result_request {
    request_id = id, conversation_id = "c", tool_call_id = "call",
  } })
  local body = assert(out[n + 1])
  assert(#out == n + 1 and body.kind == protocol.tool_result_reply.kind)
  assert(body.request_id == id and body.conversation_id == "c" and body.tool_call_id == "call")
  assert(body.text == preview and body.error == nil and body.full_tool_output_unavailable == unavailable)
end
lookup("present")
assert(os.remove(path)); assert(not nefor.fs.exists(path))
lookup("deleted", true)
assert(manager._internals.reader():context("c", { view = "history" }).messages[2].content == preview)
local cold = runtime.build { read_imported = true, resume_id = "cold", now = function() return "at" end,
  emit = function() error("historical input must not emit activity") end }
for _, payload in ipairs(retained) do cold.receive_msg { historical = true, origin = "step", payload = payload } end
assert(cold._internals.reader():context("c", { view = "history" }).messages[2].content == preview)
