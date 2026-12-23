-- The `options` node: a choice of provider, model and effort on its way to the
-- models wired after it. They take it for their next request.
local node = require("nodes.node")

local M = { name = "mag-options", kinds = { ["graph.node.options"] = true } }

function M.new(publish)
  return function(body)
    if M.kinds[body.kind] then publish(node.done(body, "nefor.options.Changed", body.input)) end
  end
end

return M
