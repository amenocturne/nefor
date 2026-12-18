-- A test-only factory that records the DynamicList collection sequence of
-- every arrival it receives, in `_G.collection_probe`, and emits nothing.

local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}

M.declaration = {
  name = "collection-probe",
  approval = node_approval.inert("collection probe"),
  params = {},
  template = { relocations = {} },
  inputs = { items = "probe.In" },
  outputs = { "probe.Out" },
  signals = {},
}

function M.construct(id, _, emit)
  _G.collection_probe = _G.collection_probe or {}
  local instance = { id = id }
  function instance.deliver(activation)
    local arrival = activation.messages[1].arrival
    local seen = _G.collection_probe
    seen[#seen + 1] = { probe = id, collection_seq = arrival.collection_seq }
    return { status = "ok" }
  end
  emit({ kind = kinds.ready, from = id })
  return instance
end

return M
