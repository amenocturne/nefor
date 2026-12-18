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

local function session_body(from, body)
  if from == "sessions" and type(body) == "table"
      and text(body.session_id) and text(body.producer_id) then return body end
end

-- Only `sessions` itself can write these controls; the same kinds from any
-- other sender are ordinary rows.
function M.frame_control(from, body)
  if not session_body(from, body) then return end
  local kind = body.kind
  if kind == protocol.session_end.kind then return kind end
  if not M.optional_id(body.request_id) then return end
  if kind == protocol.session_start.kind then
    if start_shape(body) then return kind end
  elseif text(body.resume_id) and (kind == protocol.resume_ended.kind or kind == protocol.transition_failed.kind) then
    return kind
  end
end

function M.event_control(envelope)
  if envelope and envelope.type == "event" then
    return M.frame_control(envelope.from, envelope.body)
  end
end

-- A failed acquisition never opened the session.
function M.acquisition_failure(from, body)
  if from ~= "sessions" or type(body) ~= "table" or body.kind ~= protocol.transition_failed.kind
      or not text(body.producer_id) or not text(body.message) or not M.optional_id(body.request_id) then return end
  if body.operation == "new" and body.session_id == nil and body.resume_id == nil
      and (body.before_activation == nil or body.before_activation == true) then return true end
  if body.operation == "resume" and body.before_activation == true
      and text(body.session_id) and M.optional_id(body.resume_id) then return true end
end

function M.supplementary_control(from, body)
  -- Flush completion is recorder-only even with a missing sender or malformed IDs.
  -- Reserve the kind at plugin ingress; consumers still correlate the live reply.
  if type(body) == "table" and body.kind == protocol.flush_done.kind then return body.kind end
  if M.acquisition_failure(from, body) then return body.kind end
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

function M.same_session(expected, body)
  return expected ~= nil and body.session_id == expected.session_id and body.producer_id == expected.producer_id
end

function M.same_opening(expected, body)
  return M.same_session(expected, body) and body.resume_id == expected.resume_id
    and body.request_id == expected.request_id
end

-- A failed acquisition never opened a frame, even if its IDs happen to
-- coincide with an already active opening.
function M.retires_opening(expected, body)
  return body.before_activation ~= true and M.same_opening(expected, body)
end

-- Only the exact live opening's failure after activation retires it.
function M.aborts_opening(expected, body)
  return body.operation == "resume" and body.before_activation == nil and text(body.message)
    and M.retires_opening(expected, body)
end

function M.failed_acquisition(expected, body)
  return body.before_activation == true and body.operation == "resume" and M.same_opening(expected, body)
end

return M
