-- A reader folds the existing chunk delimiters in its own delivery order.
-- This is distinct from the opening ID: live traffic can occur between chunks.
local protocol = require("nefor.session_protocol")
local M = {}

function M.reader()
  local historical = false
  return function(kind)
    if kind == protocol.replay_start.kind then historical = true end
    if kind == protocol.replay_end.kind then historical = false end
    return historical
  end
end

return M
