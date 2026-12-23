-- Session controls as actors recognise them on the bus. A resume seeds the
-- saved rows as historical log entries; nothing re-sends them.
local protocol = require("nefor.session_protocol")
local M = {}

local function text(value) return type(value) == "string" and value ~= "" end

function M.optional_id(value) return value == nil or text(value) end

-- Only `sessions` itself can write these controls; the same kinds from any
-- other sender are ordinary rows.
function M.event_control(envelope)
  if not envelope or envelope.type ~= "event" or envelope.from ~= "sessions" then return end
  local body = envelope.body
  if type(body) ~= "table" or not text(body.session_id) or not text(body.producer_id)
      or not M.optional_id(body.request_id) then return end
  local kind = body.kind
  if body.from_resume and not text(body.resume_id) then return end
  if kind == protocol.session_start.kind then return kind end
end

function M.broadcast_step(entry, json_null)
  return entry.origin == "step" and (entry.target == nil or entry.target == json_null)
end

function M.original_broadcast_step(entry)
  return M.broadcast_step(entry)
end

function M.bus_control(entry, envelope)
  if M.original_broadcast_step(entry) then
    return M.event_control(envelope)
  end
end

-- Saved starts identify producers without conferring live control authority.
function M.original_producer(entry, envelope, json_null)
  if M.broadcast_step(entry, json_null)
      and M.event_control(envelope) == protocol.session_start.kind then
    return envelope.body.producer_id
  end
end

return M
