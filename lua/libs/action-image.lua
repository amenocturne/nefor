-- A routed image's occurrence token names one action.result, not a file.
local event = require("core.event")
local action = require("nefor.action_protocol")
local sessions = require("nefor.session_protocol")
local model_context = require("nefor.image_media")
local json = require("nefor.json_copy")
local M = {}

local function text(x) return type(x) == "string" and x ~= "" end

function M.reference(image, occurrence)
  return { type = "media", media_type = image.media_type, filename = image.filename, occurrence = occurrence }
end

function M.matches(reference, body)
  return model_context.is_image_reference(reference) and model_context.is_image_media(body.output)
    and body.image_occurrence == reference.occurrence and body.output.media_type == reference.media_type
    and body.output.filename == reference.filename and body.error == nil and body.error_code == nil
end

function M.events(rows, limit)
  local events, opening = {}, 1
  for i = 1, limit do
    local row = rows[i]
    if type(row) == "table" and row.origin == "step" then
      local ev = event.decode(row)
      if ev and ev.decoded.type == "event" and text(ev.decoded.from) then
        -- Session logs retain the original start row on each opening, before
        -- live calls. Process-local IDs must not join across that boundary.
        if ev.decoded.from == "sessions" and ev.kind == sessions.session_start.kind
            and text(ev.body.session_id) then
          opening = i
        end
        ev.opening = opening
        events[i] = ev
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
  local request, err = M.unique(events, source.opening, index, function(b, from)
    return b.kind == action.request.kind and from == body.caller and b.id == body.id
  end)
  if not request then return nil, err end
  if request.body.operation ~= "read_image" or request.body.image_reference ~= true
      or request.body.executor ~= source.decoded.from then
    return nil, "image reference does not match action request"
  end
  return json.copy(body.output), request.body.tool_source, index
end

-- Read a reference before a known row of the exact actor bus log.
function M.read(rows, before, reference)
  if math.type(before) ~= "integer" or before < 1 or before > #rows + 1 then
    return nil, "invalid image reference position"
  end
  local value, detail = M.resolve(M.events(rows, before - 1), before, reference)
  if not value then return nil, detail end
  return value
end

return M
