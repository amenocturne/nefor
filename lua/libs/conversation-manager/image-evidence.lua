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

-- Returns the evidence lane of a row and, for a live row, its session control.
function M.reader()
  local saved = M.saved_reader()
  local live, active = lane(), nil
  return function(entry, envelope)
    if entry.historical then return saved and saved(entry, envelope) end
    local body = envelope.body
    local control = replay.bus_control(entry, envelope)
    if control == session.session_start.kind then
      saved, live, active = nil, lane(), body
    elseif control == session.session_end.kind and replay.same_session(active, body) then
      live, active = lane(), nil
    end
    return entry.target == nil and envelope.type == "event" and live or nil, control
  end
end

return M
