local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local store, id, n = manager.new(), "opening:conversation", 0
local function append(kind, fields)
  n = n + 1
  fields = fields or {}
  fields.kind, fields.conversation_id, fields.event_id = kind, id, "f" .. n
  assert(store:append(fields))
end
append("created")
append("message_started", { message_id = "assistant", role = "assistant" })
append("tool_exchange_started", { exchange_id = "x", message_id = "assistant" })
append("tool_call_completed", { exchange_id = "x", call = { id = "call", name = "fixture", arguments = {} } })
append("message_completed", { message_id = "assistant" })
append("message_started", { message_id = "result", role = "tool", tool_call_id = "call" })
append("message_completed", { message_id = "result" })
local current = store:peek(id)
local prior = current.last_sequence
local exchange = current.exchange_by_id.x
local preindex = store:stats().event_ids
local fact = { kind = "tool_result_recorded", event_id = "settlement", conversation_id = id,
  exchange_id = "x", allocation = "continuation", result = "kept bytes" }
local function reject(candidate, event, duplicate)
  assert(not duplicate and current.last_sequence == prior and exchange.status == "call_completed")
  assert(candidate.last_sequence == prior + 1 and candidate.exchange_by_id.x.result == fact.result)
  local wire = projection.wire_change(candidate, event)
  assert(wire.context_message_updates[1].tool_text_ref == true)
  return nil, { code = "frame_too_large" }
end
local out, err = store:append_tool_settlement(fact, reject)
assert(out == nil and err.code == "frame_too_large")
assert(current.last_sequence == prior and exchange.status == "call_completed" and exchange.result == nil)
assert(current.open_exchanges == 1 and preindex == store:stats().event_ids)
local committed, _, duplicate, accepted = store:append_tool_settlement(fact, function(candidate, event, retry)
  assert(not retry and not select(1, reject(candidate, event, retry)))
  return true
end)
assert(committed == current and not duplicate and accepted.sequence == prior + 1)
assert(exchange.result == fact.result and current.exchange_by_tool_call_id.call == exchange)
assert(current.open_exchanges == 0 and store:stats().event_ids == preindex + 1)
local _, failed = store:append_tool_settlement(fact, function(state, event, retry)
  assert(retry and state == current and event.sequence == accepted.sequence)
  return nil, { code = "frame_too_large" }
end)
assert(failed.code == "frame_too_large" and current.last_sequence == accepted.sequence)
local _, _, retry, again = store:append_tool_settlement(fact, function(_, _, repeated) return repeated end)
assert(retry and again.sequence == accepted.sequence)
fact.result = "different bytes"
local _, conflict = store:append_tool_settlement(fact, function() error("conflict may not reach admission") end)
assert(conflict.code == "event_id_conflict" and exchange.result == "kept bytes")
