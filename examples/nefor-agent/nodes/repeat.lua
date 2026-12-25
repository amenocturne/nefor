-- The `repeat` node counts how often a loop went round. A Left goes round again
-- (Again) while there are retries left. Any other value ends the loop (Over), and
-- the next one that comes starts a new count.
local node = require("nodes.node")

local M = { name = "mag-repeat", kinds = { ["graph.node.repeat"] = true } }

function M.new(publish)
  local nodes = node.new(publish)
  return nodes.receiver(M.kinds, {
    open = function() return { used = 0 } end,
    fire = function(loop, firing)
      local value = firing.input
      local decision
      if value.constructor == "Left" and loop.used < firing.params.retries then
        loop.used = loop.used + 1
        decision = { constructor = "Again", value = value.value }
      else
        loop.used = 0
        decision = { constructor = "Over", value = value }
      end
      nodes.done(firing, "nefor.repeat.Result", decision)
    end,
  })
end

return M
