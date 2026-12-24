-- Firings and answers that stay off the bus (actors.lua says what else does).
--
-- What the nodes of an agent are given, and what they answer, can be a whole prompt or
-- a list of long results, and only MAG and the node need it. So the bus gets a receipt
-- in its place (lua/libs/private-bodies.lua).
local private_bodies = require("libs.private-bodies")

local M = {
  firing = "mag.model_turn.pending", -- the receipt of a firing …
  done = "graph.node.done.pending",  -- … and of its answer
}

local PRIVATE = {
  ["mag.model_turn"] = true, ["graph.node.nudges"] = true, ["graph.node.completion_nudges"] = true,
  ["graph.node.adapter"] = true, ["graph.node.run_tool"] = true,
  ["mag.schema_result"] = true, -- what MAG says about the type of an answer
}

-- Whether the firings of this kind, and their answers, stay off the bus.
function M.keeps(kind) return PRIVATE[kind] == true end

function M.new()
  local waiting = private_bodies.new()
  local bodies = { take = waiting.take }

  -- Put a receipt of this kind on the bus instead of the body.
  function bodies.leave(from, kind, body)
    waiting.leave(from, { kind = kind,
      run_id = body.run_id, node_id = body.node_id, firing_id = body.firing_id }, body)
  end

  return bodies
end

return M
