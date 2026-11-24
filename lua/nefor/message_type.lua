-- A Lua message type has identity in this VM. Its constructor produces an
-- ordinary wire body; neither the type nor a metatable goes onto the bus.
local M = {}

function M.new(kind)
  return setmetatable({ kind = kind }, {
    __call = function(_, fields)
      local body = {}
      for key, value in pairs(fields) do body[key] = value end
      body.kind = kind
      return body
    end,
  })
end

-- Translate at the receiver, not through a process-wide kind registry.
-- Unhandled wire kinds are left to the caller's existing dispatch path.
function M.receiver(handlers)
  local types = {}
  for message in pairs(handlers) do
    types[message.kind] = message
  end
  return function(kind)
    return handlers[types[kind]]
  end
end

return M
