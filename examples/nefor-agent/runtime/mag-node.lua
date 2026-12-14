-- Ordinary actors get the live log in position order, including events
-- published before attachment but excluding imported session history.
local envelope = require("core.envelope")
local event = require("core.event")

return function(node, executor)
  local receive = node.new(function(body) envelope.emit_as(node.name, nil, body) end, executor)
  return {
    name = node.name,
    receive_msg = function(entry)
      if entry.historical or (entry.target and entry.target ~= node.name) then return end
      local ev = event.decode(entry)
      if ev and ev.decoded.type == "event" then receive(ev.body) end
    end,
  }
end
