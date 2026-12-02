local protocol = require("nefor.conversation_protocol")
local ingress_factory = require("libs.conversation-manager.settlement-ingress")
local runtime = require("libs.conversation-manager.runtime")
local json = nefor.json

local out, serial, emitted = {}, 0, {}
local fail_marker, fail_frame
local function envelope(body, from)
  return json.encode { type = "event", from = from or "mag", ts = "at", body = body }
end
local function mint()
  serial = serial + 1
  return "pending-" .. serial
end
local ingress = ingress_factory.new {
  now = function() return "at" end, encode = json.encode, mint = mint,
  try_send = function(payload)
    local body = json.decode(payload).body
    if fail_marker and body.kind == protocol.tool_settlement_pending.kind then return nil, { code = "frame_too_large" } end
    out[#out + 1] = payload
    return true
  end,
}
local actor = runtime.build {
  settlement_ingress = ingress, now = function() return "at" end,
  emit = function(payload) emitted[#emitted + 1] = json.decode(payload).body end,
  check_frame = function(payload)
    local body = json.decode(payload).body
    if fail_frame and fail_frame(body) then return nil, { code = "frame_too_large" } end
    return true
  end,
}
local function receive(payload, entry)
  entry = entry or {}
  entry.origin, entry.payload = entry.origin or "step", payload
  actor.receive_msg(entry, false)
end
local cid = "single-copy"
local function fact(kind, fields)
  fields.kind, fields.conversation_id, fields.event_id = kind, cid, mint()
  return fields
end
local function append(value)
  receive(envelope(protocol.fact_append { fact = value }))
  assert(emitted[#emitted - 1].kind == protocol.fact_recorded.kind)
end
local function stage(value)
  assert(ingress.publish { from = "mag", body = protocol.fact_append { fact = value } })
  local payload = out[#out]
  local body = json.decode(payload).body
  assert(body.kind == protocol.tool_settlement_pending.kind and body.fact == nil)
  assert(body.event_id == value.event_id and body.conversation_id == value.conversation_id)
  assert(not payload:find(value.result or value.error, 1, true))
  assert(ingress.pending_count() == 1)
  return payload, body
end
local function start(call)
  append(fact("message_started", { message_id = "assistant-" .. call, role = "assistant" }))
  append(fact("tool_exchange_started", { exchange_id = call, message_id = "assistant-" .. call }))
  local completed = fact("tool_call_completed", { exchange_id = call,
    call = { id = call, name = "fixture", arguments = {} } })
  return function()
    append(completed)
    append(fact("message_completed", { message_id = "assistant-" .. call }))
    append(fact("message_started", { message_id = "body-" .. call, role = "tool", tool_call_id = call }))
    append(fact("message_completed", { message_id = "body-" .. call }))
  end
end
local function watermark() return actor._internals.reader():watermark(cid) end
append(fact("created", {}))
local complete = start("text")
local text = fact("tool_result_recorded", { exchange_id = "text", allocation = "continuation",
  result = "kept only in canonical fact: Ä🜁", context_budget = 64 })
local mark, body = stage(text)
local prior = watermark()
local count = #emitted
-- Before-attachment/historical/targeted/impostor copies cannot redeem the slot.
receive(mark, { historical = true })
receive(mark, { target = "conversation-manager" })
receive(envelope(body, "other"))
assert(ingress.pending_count() == 1 and #emitted == count and watermark() == prior)
-- A prerequisite can already be in the queue, not yet folded at ingress.
complete()
prior = watermark()
receive(mark)
assert(ingress.pending_count() == 0 and watermark() == prior + 1)
assert(emitted[#emitted - 1].event.result == text.result and emitted[#emitted - 1].event.context_budget == 64)
assert(emitted[#emitted].change.context_message_updates[1].tool_text_ref)
count = #emitted
receive(mark)
assert(#emitted == count)
local retry = stage(text)
receive(retry)
assert(#emitted == count + 1 and emitted[#emitted].duplicate and watermark() == prior + 1)
local changed = require("nefor.json_copy").copy(text)
changed.result = "different content must conflict"
receive((stage(changed)))
assert(emitted[#emitted].code == "event_id_conflict" and watermark() == prior + 1)

start("error")()
local err = fact("tool_error_recorded", { exchange_id = "error", allocation = "continuation",
  error_format = "prefixed", error = "bounded error payload: é" })
prior = watermark()
for _, which in ipairs({ "recorded", "live delta", "replay delta" }) do
  fail_frame = function(b)
    if which == "recorded" then return b.kind == protocol.fact_recorded.kind end
    return b.kind == protocol.projection_delta.kind and (b.replay == true) == (which == "replay delta")
  end
  local n = #emitted
  receive((stage(err)))
  assert(ingress.pending_count() == 0 and watermark() == prior and #emitted == n + 1)
  assert(emitted[#emitted].code == "tool_settlement_frame_too_large" and emitted[#emitted].event_id == err.event_id)
end
fail_frame = nil
fail_marker = true
assert(ingress.publish { from = "mag", body = protocol.fact_append { fact = err } })
local rejected = json.decode(out[#out]).body
assert(rejected.kind == protocol.fact_rejected.kind and rejected.event_id == err.event_id)
assert(ingress.pending_count() == 0 and watermark() == prior)
fail_marker = false
receive((stage(err)))
assert(watermark() == prior + 1 and emitted[#emitted - 1].event.error == err.error)
assert(not ingress.publish { from = "mag", body = protocol.fact_append { fact = {
  kind = "tool_result_recorded", event_id = "image", conversation_id = cid, exchange_id = "x",
  allocation = "continuation", result = { type = "media", media_type = "image/png", data = "YQ==" },
} } })

start("long")()
local long = fact("tool_result_recorded", { exchange_id = "long", allocation = "continuation",
  result = "must not return to legacy append" })
long.event_id = string.rep("wide-id-", 90)
local long_marker = stage(long)
prior = watermark()
actor.receive_msg({ origin = "step", payload = long_marker }, true)
assert(ingress.pending_count() == 0 and watermark() == prior)
assert(emitted[#emitted].code == "tool_settlement_opening_unavailable" and emitted[#emitted].event_id == long.event_id)
fail_frame = function() error("injected preflight failure") end
receive((stage(long)))
assert(ingress.pending_count() == 0 and watermark() == prior)
assert(emitted[#emitted].code == "tool_settlement_preparation_failed" and emitted[#emitted].event_id == long.event_id)
fail_frame = nil
receive((stage(long)))
assert(watermark() == prior + 1 and emitted[#emitted - 1].event.result == long.result)

local bounded = ingress_factory.new {
  now = function() return "at" end, encode = json.encode, mint = mint,
  max_pending_bytes = 900,
  try_send = function(payload) out[#out + 1] = payload; return true end,
}
local function submit(what)
  assert(bounded.publish { from = "mag", body = protocol.fact_append { fact = what } })
  return json.decode(out[#out]).body
end
local heavy = fact("tool_result_recorded", { exchange_id = "metadata", allocation = "continuation",
  result = "tiny", output_path = string.rep("x", 1400) })
local refusal = submit(heavy)
assert(refusal.kind == protocol.fact_rejected.kind and refusal.code == "tool_settlement_ingress_full")
assert(refusal.event_id == heavy.event_id and bounded.pending_count() == 0)
heavy.output_path = nil
heavy.result = string.rep("x", 32769)
refusal = submit(heavy)
assert(refusal.kind == protocol.fact_rejected.kind and refusal.code == "tool_settlement_body_too_large")
assert(bounded.pending_count() == 0)
