-- The results of tools go to the manager past the bus. A short message on the bus says
-- that one is there, so it is recorded in its order among the other facts.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local protocol = require("nefor.conversation_protocol")
local json, eq = nefor.json, T.eq

local ingress = require("libs.conversation-manager.settlement-ingress").new()
local bus = T.bus { settlement_ingress = ingress }
local sent = {}
nefor.engine.send = function(payload) sent[#sent + 1] = { origin = "step", payload = payload } end
local function publish(fact) return ingress.publish { from = "mag", body = protocol.fact_append { fact = fact } } end

bus.create("c")
local function result_of(call, fields)
  bus.add("c", "message_started", { message_id = "calls " .. call, role = "assistant" })
  bus.add("c", "tool_exchange_started", { exchange_id = call, message_id = "calls " .. call })
  bus.add("c", "tool_call_completed", { exchange_id = call, call = { id = call, name = "read", arguments = {} } })
  bus.add("c", "message_completed", { message_id = "calls " .. call })
  local fact = { kind = "tool_result_recorded", event_id = "result " .. call, conversation_id = "c", exchange_id = call,
    allocation = "continuation" }
  for key, value in pairs(fields) do fact[key] = value end
  return fact
end
local function status(call) return bus.state("c").exchange_by_id[call].status end

eq(publish(result_of("good", { result = "large text: Ä🜁" })), true)
eq(publish(result_of("bad", { kind = "tool_error_recorded", error = "large error", error_format = "prefixed" })), true)
eq(#sent, 2)
for i, row in ipairs(sent) do
  local message = json.decode(row.payload)
  eq({ message.from, message.body.event_id }, { "mag", i == 1 and "result good" or "result bad" })
  assert(not row.payload:find("large", 1, true))
end

eq({ status("good"), status("bad") }, { "call_completed", "call_completed" }, "not before their messages")
bus.actor.receive_msg(sent[1])
eq({ status("good"), status("bad") }, { "result", "call_completed" })
bus.actor.receive_msg(sent[2])
local function read(call) return (T.projection.tool_result_text(bus.state("c"), call)) end
eq(read("good"), "large text: Ä🜁")
eq(read("bad"), "[tool error] large error")
-- A saved session has these messages too, and nothing is there for them.
local said = #bus.said
bus.actor.receive_msg(sent[1])
eq(#bus.said, said)

-- Anything else goes over the bus.
eq(publish(result_of("alone", { result = "text", allocation = false })), false)
eq(publish(result_of("image", { result = { type = "media", media_type = "image/png", data = "YQ==" } })), false)
eq(publish { kind = "turn_started", event_id = "e", conversation_id = "c" }, false)
eq(#sent, 2)
