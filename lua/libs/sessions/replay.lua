-- Session controls as actors recognise them on the bus. A resume seeds the
-- saved rows as historical log entries; nothing re-sends them.
local protocol = require("nefor.session_protocol")
local M = {}

local function text(value) return type(value) == "string" and value ~= "" end

function M.optional_id(value) return value == nil or text(value) end

local function start_shape(body)
  if body.from_resume == true and text(body.resume_id) then return "resume" end
  if (body.from_resume == nil or body.from_resume == false) and body.resume_id == nil then return "fresh" end
end

-- Only `sessions` itself can write these controls; the same kinds from any
-- other sender are ordinary rows.
function M.event_control(envelope)
  if not envelope or envelope.type ~= "event" or envelope.from ~= "sessions" then return end
  local body = envelope.body
  if type(body) ~= "table" or not text(body.session_id) or not text(body.producer_id)
      or not M.optional_id(body.request_id) then return end
  local kind = body.kind
  if kind == protocol.session_start.kind then
    if start_shape(body) then return kind end
  elseif text(body.resume_id) and (kind == protocol.resume_ended.kind or kind == protocol.transition_failed.kind) then
    return kind
  end
end

function M.broadcast_step(entry, json_null)
  return entry.origin == "step" and (entry.target == nil or entry.target == json_null)
end

function M.original_broadcast_step(entry)
  return not entry.historical and M.broadcast_step(entry)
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

function M.same_opening(expected, body)
  return expected ~= nil and body.session_id == expected.session_id and body.producer_id == expected.producer_id
    and body.resume_id == expected.resume_id and body.request_id == expected.request_id
end

function M.retires_opening(expected, body) return M.same_opening(expected, body) end

function M.failed_acquisition(expected, body)
  return body.operation == "resume" and M.same_opening(expected, body)
end

return M
