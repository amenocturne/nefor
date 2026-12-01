local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}
local INPUT = "nefor.dynamic.Collect"
local OUTPUT = "nefor.dynamic.Output"
local item = { kind = "variable", name = "T" }
local dynamic = { kind = "named", name = "nefor.dynamic.DynamicList", arguments = { item } }
local indexed = { kind = "named", name = "nefor.dynamic.Indexed", arguments = { item } }
local count = { kind = "named", name = "nefor.dynamic.DynamicCount", arguments = {} }

M.declaration = {
  name = "dynamic-output",
  -- Collects streamed items; plumbing.
  approval = node_approval.inert("dynamic output"),
  type_variables = { "T", "R" },
  semantic = {
    input = { kind = "variable", name = "R" },
    output = dynamic,
    inputs = { { wire = INPUT, type = { kind = "variable", name = "R" } } },
    outputs = { { wire = OUTPUT, type = dynamic } },
  },
  params = {},
  inputs = { value = INPUT },
  outputs = { OUTPUT },
  signals = { "kill", "drain" },
}

function M.construct(id, _, emit, deps)
  -- A traversal can receive the next collection while earlier workers are
  -- still running. Join results and the count only within their collection.
  local pending, cursor, stopped = {}, 0, false
  local instance = { id = id }

  local function failure(kind, value)
    instance.handle_kill()
    return { status = "failed", failure = kinds.Failed,
      value = { kind = kind, actor = id, value = value } }
  end

  local function finish_if_ready(sequence, collection, state)
    if state.count == nil or state.received ~= state.count then return nil end
    pending[sequence] = nil
    -- This is a new stream: worker completion can reorder input collections.
    local output_sequence = deps.next_collection_seq()
    for index = 0, state.count - 1 do
      emit({ kind = OUTPUT, from = id, collection_seq = output_sequence, value = state.values[index],
        semantic_value = state.semantic_values[index], dynamic = {
          kind = "item", collection = collection, index = index,
        } })
    end
    emit({ kind = OUTPUT, from = id, collection_seq = output_sequence, dynamic = {
      kind = "complete", collection = collection, count = state.count,
    } })
    return { status = "ok" }
  end

  function instance.deliver(activation)
    local input = (((activation or {}).messages or {})[1] or {})
    local message = input.message or {}
    local sequence = input.arrival and input.arrival.collection_seq
    local envelope = message.value
    local value = type(envelope) == "table" and envelope.value or nil
    local constructor = type(envelope) == "table" and envelope.constructor or nil
    if stopped or (constructor ~= "Item" and constructor ~= "Complete")
        or type(value) ~= "table" or type(value.collection) ~= "string"
        or math.type(sequence) ~= "integer" or sequence < 1 then
      return failure("dynamic_output_invalid_value", value)
    end
    local collection = value.collection
    local state = pending[sequence]
    if state == nil then
      -- Counts arrive in stream order, before queued workers can finish.
      -- Older sequences can still deliver worker results only while pending.
      if sequence <= cursor then return failure("dynamic_output_invalid_value", value) end
      cursor = sequence
      state = { collection = collection, received = 0, max_index = -1, values = {}, semantic_values = {} }
      pending[sequence] = state
    elseif collection ~= state.collection then
      return failure("dynamic_output_invalid_value", value)
    end
    if constructor == "Item" then
      if type(value.index) ~= "number" or value.index < 0 or value.index % 1 ~= 0
          or value.value == nil or state.values[value.index] ~= nil
          or (state.count ~= nil and value.index >= state.count) then
        return failure("dynamic_output_invalid_item", value)
      end
      local semantic_envelope = message.semantic_value
      local semantic_indexed = type(semantic_envelope) == "table" and semantic_envelope.value
      local semantic = value.value
      if type(semantic_indexed) == "table" then semantic = semantic_indexed.value end
      state.values[value.index] = value.value
      state.semantic_values[value.index] = semantic
      state.received = state.received + 1
      state.max_index = math.max(state.max_index, value.index)
    else
      if state.count ~= nil or type(value.count) ~= "number" or value.count < 0
          or value.count % 1 ~= 0 or state.max_index >= value.count then
        return failure("dynamic_output_invalid_count", value)
      end
      state.count = value.count
    end
    return finish_if_ready(sequence, collection, state)
  end

  function instance.handle_kill()
    stopped = true
    pending = {}
  end
  function instance.handle_drain()
    if next(pending) ~= nil then
      emit({ kind = kinds.failed, from = id, failure = kinds.Failed,
        value = { kind = "dynamic_output_drained_incomplete", actor = id } })
    end
    instance.handle_kill()
  end

  emit({ kind = kinds.ready, from = id })
  return instance
end

return M
