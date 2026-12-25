-- What the rows of a session say about the runs of nefor that wrote them.
local session_start = require("nefor.session_protocol").session_start

local M = {}

-- Whether an entry was said to everyone.
function M.broadcast_step(entry)
  return entry.origin == "step" and entry.target == nil
end

-- The kind of a message that opens the session, or nil. `message` is the payload of `entry`.
-- Others can say something of the same kind, and that opens nothing.
function M.bus_control(entry, message)
  if not M.broadcast_step(entry) or message.type ~= "event" or message.from ~= "sessions" then return nil end
  local body = message.body
  return type(body) == "table" and body.kind == session_start.kind and body.kind or nil
end

return M
