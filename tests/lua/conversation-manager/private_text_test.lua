-- MAG's tool results go to the manager past the bus. The bus carries a marker in
-- their place, so they arrive in order, and only the manager can take them.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local protocol = require("nefor.conversation_protocol")
local json, eq = nefor.json, T.eq

-- A bus that can refuse a message.
local function outbox()
  local box, count = { rows = {} }, 0
  box.options = {
    now = function() return "at" end,
    mint = function() count = count + 1; return "token " .. count end,
    try_send = function(payload)
      local kind = json.decode(payload).body.kind
      if box.refuses == kind then return nil, { code = "invalid_framing" } end
      box.rows[#box.rows + 1] = { origin = "step", payload = payload }
      return true
    end,
  }
  function box.last() return json.decode(box.rows[#box.rows].payload).body end
  return box
end

do
  local box = outbox()
  local ingress = require("libs.conversation-manager.settlement-ingress").new(box.options)
  local bus = T.bus { settlement_ingress = ingress }
  bus.create("c")
  local function settlement(call, text)
    bus.add("c", "message_started", { message_id = "calls " .. call, role = "assistant" })
    bus.add("c", "tool_exchange_started", { exchange_id = call, message_id = "calls " .. call })
    bus.add("c", "tool_call_completed", { exchange_id = call, call = { id = call, name = "read", arguments = {} } })
    bus.add("c", "message_completed", { message_id = "calls " .. call })
    return { kind = "tool_result_recorded", event_id = "result " .. call, conversation_id = "c", exchange_id = call,
      allocation = "continuation", result = text }
  end
  local function publish(fact) return ingress.publish { from = "mag", body = protocol.fact_append { fact = fact } } end
  local function settled() return bus.state("c").exchange_by_id.first.result end

  local first = settlement("first", "large text: Ä🜁")
  eq(publish(first), true)
  local marker = box.rows[1]
  eq({ box.last().kind, box.last().event_id }, { protocol.tool_settlement_pending.kind, "result first" })
  assert(not marker.payload:find("large text", 1, true))
  local function receive(change)
    local row = { origin = marker.origin, payload = marker.payload }
    for key, value in pairs(change or {}) do row[key] = value end
    bus.actor.receive_msg(row)
  end
  -- Neither a marker from the file, nor one for somebody else, nor a copy of it.
  bus.actor.read_old({ marker }, 1)
  receive { target = "conversation-manager" }
  receive { payload = marker.payload:gsub('"mag"', '"other"') }
  eq({ settled(), ingress.pending_count() }, { nil, 1 })
  receive()
  eq({ settled(), ingress.pending_count() }, { first.result, 0 })
  local said = #bus.said
  receive()
  eq(#bus.said, said)

  -- What can't get through is refused at once, so MAG doesn't wait for it.
  local second = settlement("second", "text")
  box.refuses = protocol.tool_settlement_pending.kind
  eq(publish(second), true)
  eq({ box.last().kind, box.last().event_id }, { protocol.fact_rejected.kind, "result second" })
  box.refuses, second.result = nil, ("x"):rep(32769)
  publish(second)
  eq(box.last().code, "tool_settlement_body_too_large")
  second.result, box.options.max_pending_bytes = "text", 100
  ingress = require("libs.conversation-manager.settlement-ingress").new(box.options)
  publish(second)
  eq({ box.last().code, ingress.pending_count() }, { "tool_settlement_ingress_full", 0 })
  -- Anything else goes over the bus.
  second.result = { type = "media", media_type = "image/png", data = "YQ==" }
  eq(publish(second), false)
end
