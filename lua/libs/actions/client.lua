-- Native action transport. Requests contain only an operation, its arguments,
-- and a correlation id; the process never receives model or graph policy.
local protocol = require("nefor.tool_protocol")
local M = {}

function M.new(peer)
  local invoke = protocol.addressed(peer, protocol.capability_invoke)
  local cancel = protocol.addressed(peer, protocol.capability_cancel)

  local function encode(body)
    return nefor.json.encode({ type = "event", from = peer, ts = nefor.engine.now(), body = body })
  end

  return {
    invoke = function(id, operation, args)
      local encoded, payload = pcall(encode, invoke { id = id, capability = operation, args = args })
      if not encoded then return false, payload, false end
      local admitted, fault = pcall(nefor.engine.deliver, peer, payload)
      return admitted, fault, true
    end,
    reply = function(body)
      if protocol.has_error(body) then return false, body.error end
      return true, body.output
    end,
    cancel = function(id)
      return pcall(function() nefor.engine.deliver(peer, encode(cancel { id = id })) end)
    end,
  }
end

return M
