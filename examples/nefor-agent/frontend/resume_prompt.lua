-- Send the direct TUI's boot prompt once the requested resume has completed
-- and the session is ready. A completion for another opening is ignored.

local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local decode = require("core.json_decode").owned

local M = {}

function M.install(expected, ready, submit)
  nefor.bus.on_event(session.resume_ended.kind, function(entry)
    if not submit then return end
    local env = decode(entry.payload)
    if replay.bus_control(entry, env) ~= session.resume_ended.kind
        or not replay.same_opening(expected, env.body) or not ready() then return end
    local send = submit
    submit = nil
    send()
  end)
end

return M
