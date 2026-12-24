-- Firings and answers that stay off the bus (actors.lua says what else does).
--
-- What the nodes of an agent are given, and what they answer, can be a whole prompt or
-- a list of long results, and only MAG and the node need it. So the bus gets a receipt, and
-- the body waits here until its reader comes to the receipt.
--
-- It isn't handed over at once: then it would overtake what was said on the bus
-- before it, such as a cancellation.
local envelope = require("core.envelope")

local M = {
  firing = "mag.model_turn.pending", -- the receipt of a firing …
  done = "graph.node.done.pending",  -- … and of its answer
}

local PRIVATE = {
  ["mag.model_turn"] = true, ["graph.node.nudges"] = true, ["graph.node.completion_nudges"] = true,
  ["graph.node.adapter"] = true, ["graph.node.run_tool"] = true,
  ["mag.schema_result"] = true, -- what MAG says about the type of an answer
}

function M.new()
  local waiting = {} -- the bodies, by the token of their receipt
  local bodies = {}

  -- Whether the firings of this kind, and their answers, stay off the bus.
  function bodies.keeps(kind) return PRIVATE[kind] == true end

  -- Put a receipt of this kind on the bus instead of the body.
  function bodies.leave(from, kind, body)
    local token = envelope.uuid_lite()
    waiting[token] = body
    envelope.emit_as(from, nil, { kind = kind, token = token,
      run_id = body.run_id, node_id = body.node_id, firing_id = body.firing_id })
  end

  -- The body of a receipt, once. With `kinds`, only a body of one of these.
  function bodies.take(receipt, kinds)
    local body = waiting[receipt.token]
    if not body or (kinds and not kinds[body.kind]) then return end
    waiting[receipt.token] = nil
    return body
  end

  return bodies
end

return M
