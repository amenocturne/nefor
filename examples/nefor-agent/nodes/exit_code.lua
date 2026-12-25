-- The `exit-code` node says what the end of a program means. The graph's author lists
-- exit codes, each with a constructor of an enum. The result of the program goes on
-- inside the one that fits, and edges choose their way by it.
--
-- A program that a signal ended has no exit code and gets the constructor for the rest.
local node = require("nodes.node")

local function constructor_for(termination, params)
  if termination.constructor == "ProcessExited" then
    for _, exit in ipairs(params.exits) do
      if exit.code == termination.value.code then return exit.constructor end
    end
  end
  return params.otherwise
end

local M = { name = "mag-exit-code", kinds = { ["graph.node.exit_code"] = true } }

function M.new(publish)
  local nodes = node.new(publish)
  return nodes.receiver(M.kinds, {
    open = function() return {} end,
    fire = function(_, firing)
      local result = firing.input
      local outcome = { constructor = constructor_for(result.termination, firing.params), value = result }
      nodes.done(firing, "nefor.process.Outcome", outcome)
    end,
  })
end

return M
