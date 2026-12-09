-- The input node a deferred workflow reply enters through. The reply comes
-- from outside the graph (the bus), after the tool call that asked for it has
-- finished; each reply is one firing that passes the result on.

local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}
local RESULT = "nefor.turn.WorkflowResult"
local result = { kind = "named", name = RESULT, arguments = {} }

M.declaration = {
  name = "workflow-results",
  approval = node_approval.inert("workflow results"),
  semantic = {
    input = result,
    output = result,
    inputs = { { wire = RESULT, type = result } },
    outputs = { { wire = RESULT, type = result } },
  },
  params = {},
  template = { relocations = {} },
  inputs = { result = RESULT },
  outputs = { RESULT },
  signals = {},
}

function M.construct(id, _, emit)
  local instance = { id = id }
  function instance.deliver(activation)
    emit({ kind = RESULT, from = id, value = activation.messages[1].message.value })
    return { status = "ok" }
  end
  emit({ kind = kinds.ready, from = id })
  return instance
end

return M
