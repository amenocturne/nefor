-- The workflow tool checked the type and selected the value before the
-- workflow started. Neither an approval delay nor a retry changes its input.
local node = require("nodes.node")

local M = { name = "mag-prior", kinds = { ["graph.node.prior"] = true } }

function M.new(publish, prior_value)
  local nodes = node.new(publish)
  return nodes.receiver(M.kinds, {
    open = function() return {} end,
    fire = function(_, firing)
      local params = firing.params
      local value = prior_value(firing.run_id, params.run_id, params.arrival_id)
      nodes.done(firing, "nefor.prior.Value", value)
    end,
  })
end

return M
