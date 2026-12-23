-- A node supplies new(publish, deps) -> receive(body, from). The sender
-- comes from the live envelope, never from the firing's context or metadata.
-- An optional relay resolves private receipts at their original bus position.
local envelope = require("core.envelope")
local event = require("core.event")

return function(node, deps, publish, resolve)
  local receive = node.new(publish or function(body) return envelope.emit_as(node.name, nil, body) end, deps)
  return {
    name = node.name,
    receive_msg = function(entry)
      if entry.historical or (entry.target and entry.target ~= node.name) then return end
      local ev = event.decode(entry)
      if not ev or ev.decoded.type ~= "event" then return end
      local body, from = ev.body, ev.decoded.from
      if resolve then body = resolve(body, from) end
      if body then receive(body, from) end
    end,
  }
end
