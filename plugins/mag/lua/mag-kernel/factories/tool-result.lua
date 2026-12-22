-- Prepare each result before the provider boundary records the merged batch.

local kinds = require("kinds")
local json_data = require("nefor.json_copy")
local node_approval = require("node-approval")
local model_context = require("libs.model-context")
local result_observation = require("result-observation")
local has_error = require("nefor.tool_protocol").has_error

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

function M.prepare(r)
  local message = {
    role = "tool", tool_call_id = r.id, name = r.name,
    error = r.error, completion_delivery = r.completion_delivery,
  }
  local path = r.full_tool_output_path
  if not has_error(message) and type(path) == "string" and path ~= "" then
    message.full_tool_output_path = path
  end
  local output = r.output
  if output == nil then output = "" end
  if not has_error(message) and (model_context.is_image_media(output) or model_context.is_image_reference(output)) then
    message.content = output
  else
    message.output_path = r.output_path
    if not has_error(message) then
      message.content, message.original_size = model_context.prepare_text(output)
    end
  end
  return message
end

-- Validate the raw
-- fields used in preparation without constraining or rewriting output itself.
function M.prepare_raw(result)
  if type(result) ~= "table" or json_data.is_array(result)
      or type(result.id) ~= "string" or result.id == ""
      or type(result.name) ~= "string" or result.name == "" then
    return nil, "must be an object with a tool call id and name"
  end
  if result.error ~= nil and type(result.error) ~= "string" then
    return nil, "has a non-string error"
  end
  if result.output_path ~= nil and type(result.output_path) ~= "string" then
    return nil, "has a non-string output path"
  end
  local delivery = result.completion_delivery
  if delivery ~= nil and delivery ~= "sync" and delivery ~= "async" then
    return nil, "has an invalid completion delivery"
  end
  return M.prepare(result)
end

function M.is_prepared(message)
  if type(message) ~= "table" or message.role ~= "tool"
      or type(message.tool_call_id) ~= "string" or message.tool_call_id == ""
      or type(message.name) ~= "string" or message.name == "" then
    return false
  end
  local size = message.original_size
  if size ~= nil and (type(size) ~= "number" or size <= 0 or math.tointeger(size) == nil) then
    return false
  end
  return has_error(message) or type(message.content) == "string"
    or model_context.is_image_media(message.content) or model_context.is_image_reference(message.content)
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
    for i, result in ipairs(results) do prepared[i] = M.prepare(result) end
    local firing_id = activation.firing_id
    emit(sign({ kind = "generic-provider.ProviderOut",
      control_metadata = firing_id and { tool_result_input_firing_id = firing_id,
        tool_result_refs = metadata and metadata.tool_result_refs } or nil,
      value = { content = prepared } }),
      result_observation.batch("content", results),
      arrival and arrival.discard_tool_batch)
    return { status = "ok" }
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
