-- A routed image's occurrence token names one action.result, not a file.
local event = require("core.event")
local action = require("nefor.action_protocol")
local sessions = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local model_context = require("nefor.image_media")
local json = require("nefor.json_copy")
local M = {}

local function text(x) return type(x) == "string" and x ~= "" end

function M.reference(image, occurrence)
  return { type = "media", media_type = image.media_type, filename = image.filename, occurrence = occurrence }
end

function M.direct_route(body, from)
  local source = type(body.kind) == "string" and body.kind:match("^(.+)%.file%.execute$")
  local invocation = body.invocation
  if from == "mag" and source and body.name == "read_image" and body.subscribed == true
      and text(body.id) and text(body.from) and math.type(body.sequence) == "integer" and body.sequence > 0
      and type(invocation) == "table" and invocation.actor_id == body.from
      and invocation.capability_id == body.id and text(invocation.tool_call_id) then
    return source
  end
end

function M.matches(reference, body)
  return model_context.is_image_reference(reference) and model_context.is_image_media(body.output)
    and body.image_occurrence == reference.occurrence and body.output.media_type == reference.media_type
    and body.output.filename == reference.filename and body.error == nil and body.error_code == nil
end

function M.events(rows, limit)
  local events, producer_first, producer_id = {}, 1, nil
  local history = replay.reader()
  for i = 1, limit do
    local row = rows[i]
    if type(row) == "table" and row.origin == "step" and row.target == nil then
      local ev = event.decode(row)
      if ev and ev.decoded.type == "event" and text(ev.decoded.from) then
        local control = ev.decoded.from == "sessions"
        -- The cooperative projection never sends session_start. A new
        -- producer also ends any incomplete frame left by a dead process.
        if control and ev.kind == sessions.session_start.kind
            and text(ev.body.session_id) and text(ev.body.producer_id)
            and ev.body.producer_id ~= producer_id then
          producer_id, producer_first = ev.body.producer_id, i
          history = replay.reader()
        end
        -- seed_log marks the original rows, not emissions into this frame.
        if row.historical == true or not history(control and ev.kind or nil, ev.body) then
          ev.producer_first = producer_first
          events[i] = ev
        end
      end
    end
  end
  return events
end

function M.unique(events, first, before, predicate)
  local found, index
  for i = first, before - 1 do
    local ev = events[i]
    if ev and predicate(ev.body, ev.decoded.from) then
      if found then return nil, "duplicate image reference evidence" end
      found, index = ev, i
    end
  end
  if not found then return nil, "missing prior image reference evidence" end
  return found, index
end

function M.resolve(events, before, reference)
  if not model_context.is_image_reference(reference) then return nil, "invalid image reference" end
  local source, index = M.unique(events, 1, before, function(body)
    return body.kind == action.result.kind and body.image_occurrence == reference.occurrence
  end)
  if not source then return nil, index end
  local body = source.body
  if not M.matches(reference, body) or not text(body.id) or not text(body.caller) then
    return nil, "image reference does not match action result"
  end
  local request, request_index = M.unique(events, source.producer_first, index, function(b, from)
    return b.kind == action.request.kind and from == body.caller and b.id == body.id
  end)
  if not request then return nil, request_index end
  if request.body.operation ~= "read_image" or request.body.image_reference ~= true
      or request.body.executor ~= source.decoded.from then
    return nil, "image reference does not match action request"
  end
  return json.copy(body.output), request.body.tool_source, index, request_index
end

-- Read a reference before the exclusive bound in the exact bus or JSONL rows.
function M.read(rows, before, reference)
  if math.type(before) ~= "integer" or before < 1 or before > #rows + 1 then
    return nil, "invalid image reference position"
  end
  local value, detail = M.resolve(M.events(rows, before - 1), before, reference)
  if not value then return nil, detail end
  return value
end

return M
