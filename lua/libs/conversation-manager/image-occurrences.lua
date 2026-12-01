local action = require("nefor.action_protocol")
local protocol = require("nefor.conversation_protocol")
local model_context = require("libs.model-context")
local domain = require("libs.conversation-manager.domain")

local M = {}

local function media_slot(fact)
  if type(fact) ~= "table" then return end
  if fact.kind == "tool_result_recorded" then return fact, "result" end
  if fact.kind == "content_chunk_appended" and type(fact.chunk) == "table"
      and fact.chunk.kind == "structured" then return fact.chunk, "data" end
end

function M.is_action_image(body)
  return body.kind == action.result.kind and type(body.image_occurrence) == "string"
    and body.image_occurrence ~= "" and model_context.is_image_media(body.output)
end

function M.is_append(body)
  if body.kind ~= protocol.fact_append.kind then return false end
  local owner, field = media_slot(body.fact)
  return owner ~= nil and model_context.is_image_media(owner[field])
end

function M.is_image_metadata(value)
  return type(value) == "table" and value.type == "media" and value.data == nil
    and type(value.media_type) == "string" and value.media_type:sub(1, 6) == "image/"
end

function M.image_metadata(image)
  return { type = image.type, media_type = image.media_type, filename = image.filename }
end

function M.recorded_event(event)
  local copy = domain.copy(event)
  local owner, field = media_slot(copy)
  owner[field] = M.image_metadata(owner[field])
  return copy
end

function M.new()
  local occurrences, actions = {}, {}
  local fold = {}

  function fold:reset() occurrences, actions = {}, {} end

  -- Ordinals are scoped by the conversation and event ID, not engine cursor:
  -- startup imports and the legacy chunker preserve this source order.
  function fold:observe(body)
    if M.is_action_image(body) then
      local id = body.image_occurrence
      if actions[id] ~= nil then actions[id] = false else actions[id] = body.output end
      return
    end
    if not M.is_append(body) then return end
    local fact = body.fact
    if type(fact.event_id) ~= "string" or type(fact.conversation_id) ~= "string" then return end
    local by_id = occurrences[fact.conversation_id] or {}
    occurrences[fact.conversation_id] = by_id
    local entries = by_id[fact.event_id] or {}
    by_id[fact.event_id] = entries
    entries[#entries + 1] = fact
    return #entries
  end

  function fold:resolve_action(event)
    local owner, field = media_slot(event)
    local ref = owner and owner[field]
    if not model_context.is_image_reference(ref) then return event end
    local image = actions[ref.occurrence]
    if image == nil then return domain.error("missing_image_occurrence", {}) end
    if image == false then return domain.error("ambiguous_image_occurrence", {}) end
    if image.media_type ~= ref.media_type or image.filename ~= ref.filename then
      return domain.error("image_occurrence_mismatch", {})
    end
    local restored = domain.copy(event)
    local dst, dst_field = media_slot(restored)
    dst[dst_field] = image
    return restored
  end

  function fold:resolve(body)
    local event, ordinal = body.event, body.image_append_occurrence
    if ordinal == nil then return self:resolve_action(event) end -- includes legacy full recorded events
    if type(event) ~= "table" or type(ordinal) ~= "number" or math.tointeger(ordinal) == nil or ordinal < 1 then
      return domain.error("invalid_image_occurrence", {})
    end
    local by_id = occurrences[event.conversation_id]
    local entries = by_id and by_id[event.event_id]
    local fact = entries and entries[ordinal]
    if not fact then return domain.error("missing_image_occurrence", {}) end
    local restored = domain.copy(event)
    local src, src_field = media_slot(fact)
    local dst, dst_field = media_slot(restored)
    local meta = dst and dst[dst_field]
    local image = src[src_field]
    if type(meta) ~= "table" or meta.data ~= nil or meta.type ~= image.type
        or meta.media_type ~= image.media_type or meta.filename ~= image.filename
        or fact.kind ~= event.kind or fact.exchange_id ~= event.exchange_id or fact.message_id ~= event.message_id then
      return domain.error("image_occurrence_mismatch", {})
    end
    dst[dst_field] = image
    return restored
  end

  return fold
end

return M
