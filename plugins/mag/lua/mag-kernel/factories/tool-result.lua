-- Project the whole tool batch against one model-context budget. Image
-- media stays structured instead of going through text projection.

local kinds = require("kinds")
local node_approval = require("node-approval")
local model_context = require("model-context")

local M = {}

local function is_image_media(value)
  return type(value) == "table"
    and value.type == "media"
    and type(value.media_type) == "string"
    and value.media_type:sub(1, 6) == "image/"
    and type(value.data) == "string"
    and value.data ~= ""
end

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

local function has_error(message)
  return type(message.error) == "string" and message.error ~= ""
end

function M.prepare(r)
  local message = {
    role = "tool", tool_call_id = r.id, name = r.name,
    error = r.error, completion_delivery = r.completion_delivery,
  }
  local output = r.output
  if output == nil then output = "" end
  if not has_error(message) and is_image_media(output) then
    message.content = output
  else
    message.output_path = r.output_path
    if not has_error(message) then
      message.content, message.original_size = model_context.prepare_text(output)
    end
  end
  return message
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
  return has_error(message) or type(message.content) == "string" or is_image_media(message.content)
end

function M.project(prepared)
  local messages, projectable, positions = {}, {}, {}
  for i, message in ipairs(prepared) do
    local content = message.content
    if has_error(message) then content = "[tool error] " .. message.error end
    messages[i] = {
      role = message.role, tool_call_id = message.tool_call_id, name = message.name,
      error = message.error, completion_delivery = message.completion_delivery,
      content = content,
    }
    if not is_image_media(content) then
      projectable[#projectable + 1] = {
        value = content, output_path = message.output_path, original_size = message.original_size,
      }
      positions[#positions + 1] = i
    end
  end
  for index, content in ipairs(model_context.project(projectable)) do
    messages[positions[index]].content = content
  end
  return messages
end

-- construct(id, params, emit, deps) -> instance
local function construct(id, emit, output_wire)
  local function sign(message)
    message.from = id
    return message
  end

  local instance = { id = id }
  function instance.deliver(activation)
    local message = activation.messages[1].message
    -- Persist one model-facing view, without the raw ToolHandle results or
    -- a second messages field. The provider finishes the shared allocation.
    local prepared = nefor.json.mark_array({})
    for i, result in ipairs(message.value.results) do prepared[i] = M.prepare(result) end
    emit(sign({ kind = output_wire,
      value = { content = prepared } }))
    return { status = "ok" }
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

function M.construct(id, _, emit)
  return construct(id, emit, "generic-provider.ProviderOut")
end

local prepared_wire = "nefor.model.PreparedToolResults"
local prepared_type = {kind="named",name="nefor.wire.PreparedToolResults",arguments={}}
M.prepared = {
  declaration = {
    name = "prepare-tool-results",
    approval = M.declaration.approval,
    semantic = {
      input = M.declaration.semantic.input, output = prepared_type,
      inputs = M.declaration.semantic.inputs,
      outputs = {{wire=prepared_wire,type=prepared_type}},
    },
    params = {}, template = M.declaration.template,
    inputs = M.declaration.inputs, outputs = { prepared_wire }, signals = {},
  },
  construct = function(id, _, emit) return construct(id, emit, prepared_wire) end,
}

return M
