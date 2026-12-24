-- What the rows of a session say about the runs of nefor that wrote them.
local session_start = require("nefor.session_protocol").session_start

local M = {}

-- Whether an entry was said to everyone.
function M.broadcast_step(entry)
  return entry.origin == "step" and entry.target == nil
end
M.original_broadcast_step = M.broadcast_step

-- The kind of a message that opens the session, or nil. `message` is the payload of `entry`.
-- Others can say something of the same kind, and that opens nothing.
function M.bus_control(entry, message)
  if not M.broadcast_step(entry) or message.type ~= "event" or message.from ~= "sessions" then return nil end
  local body = message.body
  return type(body) == "table" and body.kind == session_start.kind and body.kind or nil
end

-- The run of nefor that opened the session with this entry, or nil.
function M.original_producer(entry, message)
  if M.bus_control(entry, message) then return message.body.producer_id end
end

return M
