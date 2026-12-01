local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}
local INPUT = "nefor.dynamic.Input"
local OUTPUT = "generic-provider.ProviderOut"
local item = { kind = "variable", name = "T" }
local dynamic = { kind = "named", name = "nefor.dynamic.DynamicList", arguments = { item } }
local provider_input = {
  kind = "named", name = "nefor.contracts.ProviderInput", arguments = {},
}

M.declaration = {
  name = "dynamic-all",
  -- Collects the results of a dynamic workflow; plumbing.
  approval = node_approval.inert("dynamic collector"),
  type_variables = { "T" },
  semantic = {
    input = dynamic,
    output = provider_input,
    inputs = { { wire = INPUT, type = dynamic } },
    outputs = { { wire = OUTPUT, type = provider_input } },
  },
  params = { item_schema = "table" },
  inputs = { effect = INPUT },
  outputs = { OUTPUT },
  signals = { "kill", "drain" },
}

function M.construct(id, params, emit)
  if type(params) ~= "table" or type(params.item_schema) ~= "table"
      or type(params.item_schema.root) ~= "table" then
    return nil, string.format("dynamic-all '%s': item_schema is required", tostring(id))
  end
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
      return failure("dynamic_all_invalid_protocol", protocol)
    end
    if active == nil then
      active = { collection = protocol.collection, sequence = sequence, next_index = 0, values = {} }
    elseif protocol.collection ~= active.collection or sequence ~= active.sequence then
      return failure("dynamic_all_collection_changed", protocol)
    end
    if protocol.kind == "item" then
      if protocol.index ~= active.next_index or message.value == nil then
        return failure("dynamic_all_noncontiguous_item", protocol)
      end
      local value = message.semantic_value
      if value == nil then value = message.value end
      active.values[active.next_index + 1] = value
      active.next_index = active.next_index + 1
      return nil
    end
    if protocol.kind ~= "complete" or protocol.count ~= active.next_index then
      return failure("dynamic_all_invalid_completion", protocol)
    end

    local content = {
      mag_type = { version = params.item_schema.version or 1,
        root = { kind = "list", item = params.item_schema.root } },
      value = nefor.json.mark_array(active.values),
    }
    cursor = sequence
    active = nil
    emit({ kind = OUTPUT, from = id, value = { content = content },
      messages = { { role = "user", content = content } } })
    return { status = "ok" }
  end

  function instance.handle_kill()
    stopped = true
    active = nil
  end
  function instance.handle_drain()
    if active ~= nil then
      emit({ kind = kinds.failed, from = id, failure = kinds.Failed,
        value = { kind = "dynamic_all_drained_incomplete", actor = id } })
    end
    instance.handle_kill()
  end

  emit({ kind = kinds.ready, from = id })
  return instance
end

return M
