local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}
local wire = "nefor.graph.Value"
local packet = { kind = "variable", name = "Packet" }
M.declaration = {
  name = "host-port",
  approval = node_approval.inert("host-port"),
  params = { name = "string", direction = "string" },
  type_variables = { "Packet" },
  semantic = {
    input = packet, output = packet,
    inputs = {{ wire = wire, type = packet }},
    outputs = {{ wire = wire, type = packet }},
  },
  inputs = { packet = wire }, outputs = { wire }, signals = {},
}

function M.construct(id, _, emit)
  emit({ kind = kinds.ready, from = id })
  return { deliver = function(activation)
    emit({ kind = wire, from = id, value = activation.messages[1].message.value })
    return { status = "ok" }
  end }
end

return M
