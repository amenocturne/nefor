local protocol = require("nefor.conversation_protocol")
local sessions = require("nefor.session_protocol")
local factory = require("libs.conversation-manager.inspector-transport")
local json = nefor.json
local previous_engine = nefor.engine
local bus, socket, serial, reject_frame = {}, {}, 0, false
local function queue(payload) bus[#bus + 1] = payload; return true end
local function deliver(peer, payload)
  assert(peer == "nefor-tui")
  socket[#socket + 1] = json.decode(payload)
end
nefor.engine = { now = function() return "at" end, send = queue, deliver = deliver,
  deliver_batch = function(peer, batch) for _, p in ipairs(batch) do deliver(peer, p) end end }
local transport = factory.new {
  now = nefor.engine.now, encode = json.encode, try_send = queue,
  mint = function() serial = serial + 1; return "token" .. serial end,
  check_frame = function(frame) return not reject_frame or json.decode(frame).body.text == nil end,
}
-- The frontend's wrapper: requests go to the transport, replies come back
-- from it, session controls tell it which opening is live.
local bridge = {
  from_plugin = function(envs)
    for _, e in ipairs(envs) do
      if type(e.body) == "table" and not transport.publish_request(e) then
        queue(json.encode { type = "event", from = e.from or "nefor-tui", ts = "at", body = e.body })
      end
    end
  end,
  to_plugin = function(envs)
    for _, e in ipairs(envs) do
      local kind = type(e.body) == "table" and e.body.kind
      if kind == protocol.inspector_reply_pending.kind then
        local wire = transport.take_reply(e)
        if wire then nefor.engine.deliver("nefor-tui", wire) end
      elseif kind ~= protocol.inspector_request_pending.kind and e.from ~= "nefor-tui" then
        if e.session_control then transport.lifecycle(e.session_control, e.body) end
        nefor.engine.deliver("nefor-tui", json.encode { type = e.type, from = e.from, ts = e.ts, body = e.body })
      end
    end
  end,
}
local ordinary = { session_id = "same-session", producer_id = "first-open" }
local function control(msg, opening)
  bridge.to_plugin { { type = "event", from = "sessions", ts = "at", body = msg(opening),
    original_broadcast_step = true, session_control = msg.kind } }
end
local function env(payload)
  local e = json.decode(payload)
  e.original_broadcast_step = true
  return e
end
local function request(id, opening)
  bridge.from_plugin { { from = "nefor-tui", body = protocol.tool_result_request {
    request_id = id, conversation_id = "conversation", tool_call_id = "tool",
  } } }
  local marker = bus[#bus]
  local decoded = env(marker)
  local entry = { origin = "step", payload = marker }
  assert(decoded.body.kind == protocol.inspector_request_pending.kind and decoded.body.request_id == nil)
  assert(not transport.take_request({ origin = "step", payload = marker, historical = true }, decoded, opening))
  local value, scope = transport.take_request(entry, decoded, opening)
  assert(not transport.take_request(entry, decoded, opening))
  return value, scope
end
local function reply(incoming, scope, text)
  transport.publish_reply(protocol.tool_result_reply {
    request_id = incoming.request_id, conversation_id = incoming.conversation_id, tool_call_id = incoming.tool_call_id,
    text = text,
  }, scope)
  local marker = env(bus[#bus])
  assert(marker.body.kind == protocol.inspector_reply_pending.kind and marker.body.text == nil
    and marker.body.request_id == nil and marker.body.error == nil)
  return marker
end

control(sessions.session_start, ordinary)
local incoming, scope = request("first", ordinary)
assert(incoming.request_id == "first" and scope)
local pending = reply(incoming, scope, "private café tool text")
local delta = { type = "event", from = "conversation-manager", ts = "at", body = protocol.projection_delta { sequence = 12 } }
assert(#socket == 1 and transport.pending_count() == 1)
bridge.to_plugin { delta, pending, pending }
assert(#socket == 3 and socket[2].body.kind == protocol.projection_delta.kind
  and socket[3].body.kind == protocol.tool_result_reply.kind and socket[3].body.text == "private café tool text")
assert(transport.pending_count() == 0)

reject_frame = true
incoming, scope = request("oversized", ordinary)
bridge.to_plugin { reply(incoming, scope, "oversized") }
assert(socket[#socket].body.error.code == "tool_result_reply_too_large" and socket[#socket].body.text == nil)
reject_frame = false

incoming, scope = request("old-opening", ordinary)
pending = reply(incoming, scope, "old opening")
local reopened = { session_id = "same-session", producer_id = "next-open" }
control(sessions.session_end, ordinary)
control(sessions.session_start, reopened)
local sent, rows = #socket, #bus
bridge.to_plugin { pending }
transport.publish_reply(protocol.tool_result_reply { request_id = "old-opening", text = "stale" }, scope)
assert(#socket == sent and #bus == rows and transport.pending_count() == 0)
incoming, scope = request("fresh-opening", reopened)
bridge.to_plugin { reply(incoming, scope, "current") }
assert(socket[#socket].body.request_id == "fresh-opening" and transport.pending_count() == 0)
for _, payload in ipairs(bus) do
  local body = json.decode(payload).body
  assert(body.kind == protocol.inspector_request_pending.kind or body.kind == protocol.inspector_reply_pending.kind)
end
nefor.engine = previous_engine

nefor.engine = { now = function() return "at" end, send = queue, deliver = deliver,
  deliver_batch = function(peer, batch) for _, p in ipairs(batch) do deliver(peer, p) end end }
incoming, scope = request("before-tui-loss", reopened)
pending = reply(incoming, scope, "held reply")
assert(transport.pending_count() == 1)
transport.disconnect()
local offline, bus_size = #socket, #bus
bridge.to_plugin { pending }
transport.publish_reply(protocol.tool_result_reply { request_id = "after-queue-loss", text = "stale" }, scope)
assert(transport.pending_count() == 0 and #socket == offline and #bus == bus_size)
nefor.engine = previous_engine
