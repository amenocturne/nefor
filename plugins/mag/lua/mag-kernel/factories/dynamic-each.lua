local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}
local INPUT = "nefor.dynamic.Input"
local INDEXED = "nefor.dynamic.Indexed"
local COMPLETE = "nefor.dynamic.Complete"
local item = { kind = "variable", name = "T" }
local dynamic = { kind = "named", name = "nefor.dynamic.DynamicList", arguments = { item } }
local indexed = { kind = "named", name = "nefor.dynamic.Indexed", arguments = { item } }
local count = { kind = "named", name = "nefor.dynamic.DynamicCount", arguments = {} }

M.declaration = {
  name = "dynamic-each",
  -- Starts one instance of a template per item; what those instances do is
  -- declared by the template's own nodes, which are assessed with the workflow.
  approval = node_approval.inert("dynamic fan-out"),
  type_variables = { "T" },
  semantic = {
    input = dynamic,
    output = { kind = "primitive", name = "JsonValue" },
    inputs = { { wire = INPUT, type = dynamic } },
    outputs = {
      { wire = INDEXED, type = indexed },
      { wire = COMPLETE, type = count },
    },
  },
  params = {},
  inputs = { effect = INPUT },
  outputs = { INDEXED, COMPLETE },
  signals = { "kill", "drain" },
}

function M.construct(id, _, emit)
  local active, cursor, stopped = nil, 0, false
  local instance = { id = id }

  local function failure(kind, protocol)
    instance.handle_kill()
    return { status = "failed", failure = kinds.Failed,
      value = { kind = kind, actor = id, protocol = protocol } }
  end

  function instance.deliver(activation)
    local input = (((activation or {}).messages or {})[1] or {})
    local message = input.message or {}
    local sequence = input.arrival and input.arrival.collection_seq
    local protocol = message.dynamic
    if stopped or type(protocol) ~= "table" or type(protocol.collection) ~= "string"
        or math.type(sequence) ~= "integer" or sequence <= cursor then
      return failure("dynamic_each_invalid_protocol", protocol)
    end
    if active == nil then
      active = { collection = protocol.collection, sequence = sequence, next_index = 0 }
    elseif protocol.collection ~= active.collection or sequence ~= active.sequence then
      return failure("dynamic_each_collection_changed", protocol)
    end
    if protocol.kind == "item" then
      if protocol.index ~= active.next_index or message.value == nil then
        return failure("dynamic_each_noncontiguous_item", protocol)
      end
      local index = active.next_index
      active.next_index = index + 1
      local semantic = message.semantic_value
      if semantic == nil then semantic = message.value end
      emit({ kind = INDEXED, from = id, collection_seq = sequence, value = {
        collection = active.collection, index = index, value = message.value,
      }, semantic_value = {
        collection = active.collection, index = index,
        value = semantic,
      } })
      return nil
    end
    if protocol.kind == "complete" then
      if protocol.count ~= active.next_index then
        return failure("dynamic_each_wrong_final_count", protocol)
      end
      cursor = sequence
      active = nil
      emit({ kind = COMPLETE, from = id, collection_seq = sequence,
        value = { collection = protocol.collection, count = protocol.count } })
      return { status = "ok" }
    end
    return failure("dynamic_each_unknown_event", protocol)
  end

  function instance.handle_kill()
    stopped = true
    active = nil
  end
  function instance.handle_drain()
    if active ~= nil then
      emit({ kind = kinds.failed, from = id, failure = kinds.Failed,
        value = { kind = "dynamic_each_drained_incomplete", actor = id } })
    end
    instance.handle_kill()
  end

  emit({ kind = kinds.ready, from = id })
  return instance
end

return M
