-- Prepares a tool batch for the embedded `llm`, whose loop only tests run:
-- shipped graphs send the handle to the model node itself.

local kinds = require("kinds")
local node_approval = require("node-approval")
local tool_protocol = require("nefor.tool_protocol")
local prepare = require("factories.tool-result").prepare

local M = {}

M.declaration = {
  name = "tool-result",
  -- Passes tool results back to the model.
  approval = node_approval.inert("tool result"),
  semantic = {
    input={kind="named",name="nefor.wire.ToolHandle",arguments={}},
    output={kind="named",name="nefor.contracts.ProviderInput",arguments={}},
    inputs={{wire="generic-tool.ToolHandle",type={kind="named",name="nefor.wire.ToolHandle",arguments={}}}},
    outputs={{wire="generic-provider.ProviderOut",type={kind="named",name="nefor.contracts.ProviderInput",arguments={}}}},
  },

  params = {},
  template = { relocations = {} },

  inputs = {
    handle = "generic-tool.ToolHandle",
  },

  outputs = {
    "generic-provider.ProviderOut",
  },

  signals = {},
}

local function statuses(results)
  local slots = nefor.json.mark_array({})
  for i, result in ipairs(results) do
    slots[i] = {
      id = result.id,
      name = result.name,
      status = tool_protocol.has_error(result) and "error" or "ok",
      output_path = result.output_path,
    }
  end
  return { kind = "tool_result_status", value = { content = slots } }
end

-- construct(id, params, emit, deps) -> instance
function M.construct(id, _, emit, deps)
  local function sign(message)
    message.from = id
    return message
  end

  local instance = { id = id }
  function instance.deliver(activation)
    local input = activation.messages[1]
    local message = input.message
    local arrival = input.arrival
    local metadata = arrival and arrival.control_metadata
    -- Prepare the live value, not the durable model view. The provider merges
    -- the batch and records the canonical settlement at its context boundary.
    local prepared = nefor.json.mark_array({})
    local results, err = deps.take_results(message.value)
    if not results then return { status = "failed", failure = kinds.Failed, value = { error = err } } end
    for i, result in ipairs(results) do prepared[i] = prepare(result) end
    emit(sign({ kind = "generic-provider.ProviderOut",
      control_metadata = { tool_result_refs = metadata and metadata.tool_result_refs },
      value = { content = prepared } }),
      statuses(results),
      arrival and arrival.discard_tool_batch)
    return { status = "ok" }
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
