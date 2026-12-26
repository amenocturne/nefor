-- Given (Left(a), t) or (Right(b), t), carry t along the chosen branch.
local node = require("nodes.node")

local M = { name = "mag-distribute", kinds = { ["graph.node.distribute"] = true } }

function M.new(publish)
  local nodes = node.new(publish)
  return nodes.receiver(M.kinds, {
    open = function() return {} end,
    fire = function(_, firing)
      local choice, other = firing.input[1], firing.input[2]
      -- A nullary constructor omits its Unit payload. The pair still needs both slots.
      local payload = choice.value
      if payload == nil then payload = nefor.json.decode("null") end
      nodes.done(firing, "nefor.distribute.Result", {
        constructor = choice.constructor, value = nefor.json.mark_array({ payload, other }),
      })
    end,
  })
end

return M
