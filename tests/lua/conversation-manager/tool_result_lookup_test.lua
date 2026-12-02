local protocol = require("nefor.conversation_protocol")
local runtime = require("libs.conversation-manager.runtime")
local service = require("libs.conversation-manager.service").new()
local model_context = require("libs.model-context")
local json = nefor.json
local emitted, serial = {}, 0
local tape
local reject_text_frame = false
local function emit(payload)
  emitted[#emitted + 1] = json.decode(payload).body
  if tape then tape[#tape + 1] = { origin = "fixture", payload = payload } end
end
local actor = runtime.build({
  service = service,
  now = function() return "t" end,
  replay_active = function() return false end,
  emit = emit,
  try_emit = function(payload)
    if reject_text_frame and json.decode(payload).body.text ~= nil then
      return nil, { code = "frame_too_large" }
    end
    emit(payload)
    return true
  end,
})
local function receive(body, from)
  local row = { origin = "fixture", payload = json.encode({ type = "event", from = from or "fixture", body = body }) }
  if tape then tape[#tape + 1] = row end
  actor.receive_msg(row)
end
local function add(kind, fields, conversation_id)
  local fact = fields or {}
  serial = serial + 1
  fact.event_id, fact.kind, fact.conversation_id = "fact:" .. serial, kind, conversation_id or "actual"
  local before = #emitted
  receive(protocol.fact_append { fact = fact,
    image_append_id = model_context.is_image_media(fact.result) and "image:" .. serial or nil })
  assert(emitted[before + 1].kind == protocol.fact_recorded.kind, emitted[before + 1].code)
  assert(emitted[before + 2].kind == protocol.projection_delta.kind)
  return emitted[before + 1].event, emitted[before + 2].change
end
local function lookup(conversation_id, call_id, expected_error)
  serial = serial + 1
  local id, before = "lookup:" .. serial, #emitted
  receive(protocol.tool_result_request { request_id = id, conversation_id = conversation_id, tool_call_id = call_id })
  assert(#emitted == before + 1, "each live request settles once")
  local reply = emitted[before + 1]
  assert(reply.kind == protocol.tool_result_reply.kind)
  assert(reply.request_id == id and reply.conversation_id == conversation_id and reply.tool_call_id == call_id)
  assert(reply.context == nil and reply.projection == nil)
  if expected_error then
    assert(reply.text == nil and reply.error and reply.error.code == expected_error,
      reply.error and reply.error.code or "unexpected text")
  else
    assert(reply.error == nil and type(reply.text) == "string", reply.error and reply.error.code)
    return reply.text
  end
end
local function start_call(assistant, id)
  add("tool_exchange_started", { message_id = assistant, exchange_id = "x:" .. id, tool_call_id = id })
end
local function start_batch(assistant, ids)
  add("message_started", { message_id = assistant, role = "assistant" })
  for _, id in ipairs(ids) do
    start_call(assistant, id)
    add("tool_call_completed", { exchange_id = "x:" .. id, call = { id = id, name = "fixture", arguments = {} } })
  end
  add("message_completed", { message_id = assistant })
end
local function start_result(id)
  add("message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
end
local function finish_result(id)
  return add("message_completed", { message_id = "r:" .. id })
end
local function settle(id, result, allocation, original_size, output_path)
  return add("tool_result_recorded", { exchange_id = "x:" .. id, result = result, allocation = allocation,
    original_size = original_size, output_path = output_path })
end

add("created", { provenance = { provider = "p", model = "m", surface = "lead" } })
add("created", { provenance = { provider = "p", model = "m", surface = "lead" } }, "other")
start_batch("batch", { "first", "second", "third", "last", "small" })
lookup("actual", "first", "tool_result_not_settled")
local raw = string.rep("a", model_context.ITEM_LIMIT + 1000)
local prepared, size = model_context.prepare_text(raw)
local path = "fixture/full-output"
-- Settlement order is deliberately the reverse of assistant call order.
start_result("last")
local fact, change = settle("last", prepared, "continuation", size, path)
assert(prepared ~= raw and fact.result == prepared and fact.original_size == size)
assert(change.exchange.id == "x:last" and change.exchange.tool_call_id == "last")
assert(change.exchange.status == "result" and change.exchange.allocation == "continuation")
assert(change.exchange.result == nil and change.exchange.error == nil, "delta leaked joined raw ends")
assert(change.context_message_updates == nil, "no exact render until the batch settles")
lookup("actual", "last", "tool_result_not_settled")
finish_result("last")
lookup("actual", "last", "tool_result_not_settled")
for _, id in ipairs({ "small", "third", "second", "first" }) do
  start_result(id)
  if id == "small" then settle(id, "s", "continuation", 1)
  else settle(id, prepared, "continuation", size, path) end
  finish_result(id)
end

local reader = service:reader()
local function context() return reader:context("actual") end
local before = context()
-- The same settled service remains readable, but stock manager ingress must
-- not mint a legacy result reply into its bus before the private transport.
local private_only = runtime.build({ service = service, now = function() return "t" end,
  replay_active = function() return false end, private_tool_result_lookup_only = true,
  emit = function() error("stock manager emitted a raw lookup reply") end })
assert(type(reader:tool_result_text("actual", "first")) == "string")
private_only.receive_msg({ origin = "fixture", payload = json.encode({ type = "event", from = "trusted-lua",
  body = protocol.tool_result_request { request_id = "raw-denied", conversation_id = "actual", tool_call_id = "first" } }) })

local last_text, first_text = lookup("actual", "last"), lookup("actual", "first")
local share = (model_context.TURN_LIMIT - 1) // 4
assert((model_context.TURN_LIMIT - 1) % 4 ~= 0, "fixture needs a remainder")
assert(last_text == model_context._render(prepared, share, path, size))
assert(first_text == model_context._render(prepared, share + 1, path, size))
assert(first_text ~= last_text and last_text:find("Full output: " .. path, 1, true))
assert(last_text == before.messages[2].content and first_text == before.messages[6].content)
assert(lookup("actual", "small") == "s")
lookup("other", "last", "tool_call_not_found")
lookup("absent", "last", "conversation_not_found")
lookup(nil, "last", "invalid_tool_result_request")
lookup("actual", "x:last", "tool_call_not_found")

local compaction = { request_id = "compacted", provider = "p", model = "m", epoch_id = before.policy_state.epoch_id,
  history_id = before.history_id, context_watermark = before.watermark, history_cutoff = before.history_length,
  trigger = "manual" }
add("context_compaction_requested", compaction)
add("context_compaction_completed", { request_id = compaction.request_id, provider = compaction.provider,
  model = compaction.model, epoch_id = compaction.epoch_id, history_id = compaction.history_id,
  context_watermark = compaction.context_watermark, history_cutoff = compaction.history_cutoff,
  checkpoint = { provider = "p", model = "m", format = "fixture", artifact = { data = "not tool text" } },
  compatibility = { provider = "p", model = "m", format = "fixture" } })
assert(context().compaction.request_id == "compacted" and #context().tail_messages == 0)
assert(lookup("actual", "last") == last_text and lookup("actual", "first") == first_text)
reject_text_frame = true
lookup("actual", "first", "tool_result_reply_too_large")
reject_text_frame = false

start_batch("extras", { "image", "error", "empty" })
start_result("image")
settle("image", { type = "media", media_type = "image/png", data = "fixture" }, "continuation")
local _, early = finish_result("image")
assert(early.message.content == nil and early.message.tool_image_media_type == nil, "unsettled batch is not ready")
start_result("error")
fact, change = add("tool_error_recorded", { exchange_id = "x:error", allocation = "continuation",
  error_format = "prefixed", error = "failed" })
assert(fact.error == "failed" and change.exchange.status == "error" and change.exchange.error == nil,
  "only the canonical fact carries the raw continuation error")
finish_result("error")
start_result("empty")
fact, change = settle("empty", "", "continuation")
assert(fact.result == "" and change.exchange.result == nil)
local image_update
for _, message in ipairs(change.context_message_updates) do
  if message.tool_call_id == "image" then image_update = message end
end
assert(image_update and image_update.tool_image_media_type == "image/png"
  and image_update.content == nil and #image_update.structured == 0, "release carries only image metadata")
local _, completion = finish_result("empty")
assert(completion.message.content == nil and completion.context_messages[1].content == nil
  and completion.message.tool_text_ref and completion.context_messages[1].tool_text_ref,
  "the ready empty string is referenced, not confused with an image or unsettled output")
lookup("actual", "image", "unsupported_tool_result_text")
assert(lookup("actual", "error") == "[tool error] failed")
assert(lookup("actual", "empty") == "")

-- An open call can carry a provisional ID already used by another exchange.
-- The latest completed-call index alone cannot distinguish this state.
add("message_started", { message_id = "next", role = "assistant" })
add("tool_exchange_started", { message_id = "next", exchange_id = "provisional", tool_call_id = "last" })
lookup("actual", "last", "tool_result_ambiguous")

-- Both reads have finished in the same model turn, but only the first
-- occurrence belongs to the first exchange. Submit the wrong reference before
-- any result is recorded for either exchange.
local conversation_id, turn_id, run_id = "images", "same-turn", "same-run"
local function image_fact(kind, fields)
  fields.turn_id, fields.run_id = turn_id, run_id
  return add(kind, fields, conversation_id)
end
tape = {}
add("created", {}, conversation_id)
image_fact("turn_started", {})
image_fact("message_started", { message_id = "reads", role = "assistant" })
for _, id in ipairs({ "read-first", "read-second" }) do
  image_fact("tool_exchange_started", { exchange_id = "x:" .. id, message_id = "reads" })
  image_fact("tool_call_completed", { exchange_id = "x:" .. id,
    call = { id = id, name = "read_image", arguments = { path = id .. "/same.png" } } })
end
image_fact("message_completed", { message_id = "reads" })
image_fact("message_started", { message_id = "first-result", role = "tool", tool_call_id = "read-first" })

local function routed_image(id, data)
  local outer, inner, action_id = "outer:" .. id, "inner:" .. id, "action:" .. id
  local reference = { type = "media", media_type = "image/png", filename = "same.png", occurrence = "token:" .. id }
  receive({ kind = "basic-tools.tool.invoke", name = "read_image", id = inner, caller_id = outer,
    invocation = { capability_id = outer, conversation_id = conversation_id, turn_id = turn_id,
      run_id = run_id, tool_call_id = id } }, "tool-gate")
  receive({ kind = "action.request", operation = "read_image", id = action_id,
    executor = "actions", image_reference = true }, "basic-tools")
  receive({ kind = "action.result", id = action_id, caller = "basic-tools", image_occurrence = reference.occurrence,
    output = { type = reference.type, media_type = reference.media_type, filename = reference.filename, data = data } }, "actions")
  receive({ kind = "tool.result", id = inner, name = "read_image", output = reference }, "basic-tools")
  receive({ kind = "tool.result", id = outer, name = "read_image", output = reference }, "tool-gate")
  return reference
end
local first_image = routed_image("read-first", "YQ==")
local second_image = routed_image("read-second", "Yg==")
local first_result = { kind = "tool_result_recorded", event_id = "image-first-result", exchange_id = "x:read-first",
  conversation_id = conversation_id, turn_id = turn_id, run_id = run_id, result = second_image }
local count = #emitted
receive(protocol.fact_append { fact = first_result })
assert(emitted[count + 1].kind == protocol.fact_rejected.kind)
assert(emitted[count + 1].code == "image_exchange_mismatch", emitted[count + 1].code)
assert(emitted[count + 1].image_acceptance.source.tool_call_id == "read-second")
assert(service:writer():owned(conversation_id).exchange_by_id["x:read-first"].status == "call_completed")

first_result.result = first_image
count = #emitted
receive(protocol.fact_append { fact = first_result })
assert(emitted[count + 1].kind == protocol.fact_recorded.kind, emitted[count + 1].code)
assert(emitted[count + 1].image_acceptance.source.tool_call_id == "read-first")
assert(service:writer():owned(conversation_id).exchange_by_id["x:read-first"].result.data == "YQ==")
image_fact("message_completed", { message_id = "first-result" })
local late = runtime.build { emit = function() error("late catch-up must not publish") end,
  replay_active = function() return false end }
for _, row in ipairs(tape) do late.receive_msg(row, true) end
local late_context = assert(late._internals.reader():context(conversation_id))
assert(late_context.messages[2].content.data == "YQ==", "late catch-up lost routed image bytes")
