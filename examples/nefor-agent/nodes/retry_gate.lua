-- The `retry-gate` node: lets the first `max_retries` values through to be tried
-- again (Continue), and every later one out as given up (Exhausted).
local node = require("nodes.node")

local M = { name = "mag-retry", kinds = { ["graph.node.retry_gate"] = true } }

function M.new(publish)
  return node.receiver(M.kinds, {
    open = function() return { used = 0 } end,
    fire = function(gate, firing)
      local maximum = firing.params.max_retries
      -- MAG's Int can be negative.
      if maximum < 0 then
        return publish(node.failed(firing,
          ("retry-gate '%s': max_retries must be a non-negative integer"):format(firing.node_id)))
      end
      local again = gate.used < maximum
      if again then gate.used = gate.used + 1 end
      publish(node.done(firing, "nefor.retry.Result",
        { constructor = again and "Continue" or "Exhausted", value = firing.input }))
    end,
  })
end

return M
