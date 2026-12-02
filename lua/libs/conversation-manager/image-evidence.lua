local replay = require("libs.sessions.replay")
local session = require("nefor.session_protocol")

local M = {}

local function lane()
  return { requests = {}, routes = {}, actions = {}, pending = {} }
end

-- A saved start changes the evidence segment, not the live session. Without
-- a start, old logs still have a single independent, unknown-source segment.
function M.saved_reader(json_null)
  local saved, producer = lane(), nil
  return function(entry, envelope)
    if envelope.type ~= "event" or not replay.broadcast_step(entry, json_null) then return end
    local source = replay.original_producer(entry, envelope, json_null)
    if source and source ~= producer then saved, producer = lane(), source end
    return saved
  end
end

function M.reader()
  local classify = replay.reader()
  local saved = M.saved_reader()
  local live, projected, producer = lane(), nil, nil
  local active, opening
  return function(entry, envelope)
    local historical, delimiter, source = classify(entry, envelope)
    if entry.historical then return historical, saved and saved(entry, envelope) end
    local body = envelope.body
    if delimiter == "start" then
      -- Even an empty chunk can mark a producer change. Only a delimiter
      -- validated by the reader can supply this attribution.
      source = replay.optional_id(body.source_producer_id) and body.source_producer_id or nil
      if not projected or producer ~= source then projected, producer = lane(), source end
      return historical
    elseif delimiter == "end" then
      return historical
    elseif historical then
      if replay.broadcast_step(entry) and envelope.type == "event" and source == producer then
        return historical, projected
      end
      return historical
    end
    local control = replay.bus_control(entry, envelope)
    if control == session.session_start.kind then
      saved, live, projected, producer = nil, lane(), nil, nil
      active, opening = body, body.from_resume and body or nil
    elseif control == session.session_end.kind and replay.same_session(active, body) then
      live, projected, producer = lane(), nil, nil
      active, opening = nil, nil
    elseif (control == session.transition_failed.kind or control == session.resume_ended.kind)
        and replay.retires_opening(opening, body) then
      projected, producer, opening = nil, nil, nil
    end
    return historical, entry.target == nil and envelope.type == "event" and live or nil, control
  end
end

return M
