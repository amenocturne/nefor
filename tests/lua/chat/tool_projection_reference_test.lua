local chat = require("frontend.chat.conversation_projection")
local lead_factory = require("libs.agentic-loop.conversation_projection")
local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local model_context = require("libs.model-context")
local media = require("libs.conversation-manager.image-occurrences")
local protocol = require("nefor.conversation_protocol")

local function run(omit, legacy)
  local id = "mixed-image"
  local store, lead = manager.new(), lead_factory.new()
  local state = chat.reduce(chat.new(), protocol.active_changed { conversation_id = id })
  local function event(kind, fields, held)
    local fact = fields or {}
    fact.kind, fact.conversation_id = kind, id
    local current = store:peek(id)
    fact.event_id = "f-" .. tostring(current and current.last_sequence + 1 or 1)
    local after, err, _, recorded = store:append(fact)
    assert(after, err and err.code)
    local wire = kind == "tool_result_recorded" and model_context.is_image_media(fact.result)
      and media.recorded_event(recorded) or recorded
    state = chat.reduce(state, protocol.fact_recorded { event = wire })
    assert(not lead:apply_recorded(recorded, id))
    local delta = protocol.projection_delta { conversation_id = id, sequence = recorded.sequence,
      change = projection.wire_change(store:peek(id), recorded) }
    if not held then
      state = chat.reduce(state, delta)
      assert(lead:apply_delta(delta))
    end
    return delta, projection.change(store:peek(id), recorded)
  end
  event("created", { provenance = { provider = "p", model = "m", surface = "lead" } })
  event("message_started", { message_id = "assistant", role = "assistant" })
  local ids = { "image", "text-a", "text-b", "text-c" }
  local expected = {}
  for _, call in ipairs(ids) do
    event("tool_exchange_started", { exchange_id = call, message_id = "assistant" })
    event("tool_call_completed", { exchange_id = call, call = { id = call, name = "fixture", arguments = {} } })
  end
  event("message_completed", { message_id = "assistant" })
  for _, call in ipairs(ids) do
    event("message_started", { message_id = "m-" .. call, role = "tool", tool_call_id = call })
    event("message_completed", { message_id = "m-" .. call })
  end
  event("tool_result_recorded", { exchange_id = "image", allocation = "continuation",
    result = { type = "media", media_type = "image/png", data = "YQ==", filename = "a.png" } })
  local marker, full_change
  for i = 2, #ids do
    local call = ids[i]
    expected[call] = string.rep(tostring(i), model_context.ITEM_LIMIT)
    marker, full_change = event("tool_result_recorded", { exchange_id = call, allocation = "continuation", result = expected[call] }, i == #ids)
  end
  local cache = assert(state.facts.tool_text[id])
  assert(cache[marker.sequence], "release fact captures the exact branch before its marker")
  local bad = protocol.projection_delta { conversation_id = id, sequence = marker.sequence, change = "bad" }
  local same, actions = chat.reduce(state, bad)
  assert(same == state and #actions == 0 and not lead:apply_delta(bad))
  bad.change = { kind = marker.change.kind, context_message_updates = { false } }
  same, actions = chat.reduce(state, bad)
  assert(same == state and #actions == 0 and not lead:apply_delta(bad))
  bad.change = { kind = marker.change.kind, context_message_updates = { { id = "not-this-fact", tool_text_ref = true } } }
  same, actions = chat.reduce(state, bad)
  assert(same == state and #actions == 0 and not lead:apply_delta(bad))
  local partial = protocol.projection_delta { conversation_id = id, sequence = marker.sequence,
    change = require("nefor.json_copy").copy(marker.change) }
  local updates = partial.change.context_message_updates
  local dropped
  for i, message in ipairs(updates) do
    if message.tool_text_ref then dropped = table.remove(updates, i); break end
  end
  assert(dropped and #updates >= 2)
  same, actions = chat.reduce(state, partial)
  assert(same == state and #actions == 0 and not lead:apply_delta(partial))
  -- Preserve all text slots while dropping the last non-text (image) update.
  -- Both the reference and the older full-body wire forms must reject it.
  for _, change in ipairs({ marker.change, full_change }) do
    local missing_image = protocol.projection_delta { conversation_id = id, sequence = marker.sequence,
      change = require("nefor.json_copy").copy(change) }
    local removed = table.remove(missing_image.change.context_message_updates)
    assert(removed.tool_call_id == "image" and removed.tool_text_ref == nil)
    same, actions = chat.reduce(state, missing_image)
    assert(same == state and #actions == 0 and not lead:apply_delta(missing_image),
      "omitting a non-text release must reject the whole marker")
  end
  local forged = protocol.projection_delta { conversation_id = id, sequence = marker.sequence + 1,
    change = { kind = "rewind_committed" } }
  same, actions = chat.reduce(state, forged)
  assert(same == state and #actions == 0 and not lead:apply_delta(forged))
  local inactive = chat.reduce(state, protocol.active_changed { conversation_id = "other" })
  local fake_compact = protocol.projection_delta { conversation_id = id, sequence = marker.sequence + 1,
    change = { kind = "message_completed", completed_text_message = false } }
  same, actions = chat.reduce(inactive, fake_compact)
  assert(same == inactive and #actions == 0)
  local unselected = chat.new()
  fake_compact.conversation_id = nil
  same, actions = chat.reduce(unselected, fake_compact)
  assert(same == unselected and #actions == 0)
  assert(cache[marker.sequence], "malformed, incomplete and rejected later markers cannot consume the valid capture")

  local future = event("message_started", { message_id = "later", role = "user" }, true)
  if omit then
    state = chat.reduce(state, future)
    assert(lead:apply_delta(future))
    assert(cache[marker.sequence] == nil, "missing marker retires when later ordered projection arrives")
    same, actions = chat.reduce(state, marker)
    assert(same == state and #actions == 0 and not lead:apply_delta(marker))
  else
    local release = legacy and protocol.projection_delta { conversation_id = id,
      sequence = marker.sequence, change = full_change } or marker
    state, actions = chat.reduce(state, release)
    assert(lead:apply_delta(release))
    local outputs = {}
    for _, action in ipairs(actions) do
      if action.kind == "tool_completed" then outputs[action.exchange_id] = action.output end
    end
    assert(outputs.image == "[Image result: image/png]")
    for call, bytes in pairs(expected) do
      assert(outputs[call] == bytes, "inline image metadata must not consume " .. call .. " byte share")
    end
    local history = lead:history()
    for i = 2, #ids do assert(history[i + 1].content == expected[ids[i]]) end
    assert(cache[marker.sequence] == nil)
    same, actions = chat.reduce(state, marker)
    assert(same == state and #actions == 0 and not lead:apply_delta(marker))
  end
end

run(false)
run(false, true)
run(true)

-- A structured error value that resembles image metadata was ordinary
-- textual input, not a byte-free image occurrence.
do
  local store = manager.new()
  local n = 0
  local function event(kind, fields)
    n = n + 1
    fields = fields or {}
    fields.kind, fields.conversation_id, fields.event_id = kind, "c", "f" .. n
    local after, err = store:append(fields)
    assert(after, err and err.code)
  end
  event("created")
  event("message_started", { message_id = "assistant", role = "assistant" })
  event("tool_exchange_started", { exchange_id = "x", message_id = "assistant" })
  event("tool_call_completed", { exchange_id = "x", call = { id = "call", name = "fixture", arguments = {} } })
  event("message_completed", { message_id = "assistant" })
  event("message_started", { message_id = "tool", role = "tool", tool_call_id = "call" })
  event("tool_error_recorded", { exchange_id = "x", allocation = "continuation", error = "failed",
    error_content = { type = "media", media_type = "image/png" } })
  event("message_completed", { message_id = "tool" })
  assert(type(projection.tool_result_text(store:peek("c"), "call")) == "string")
end
