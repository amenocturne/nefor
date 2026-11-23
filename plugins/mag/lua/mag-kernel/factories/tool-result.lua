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

local function to_message(r)
  r = r or {}
  local content
  if type(r.error) == "string" and r.error ~= "" then
    content = "[tool error] " .. r.error
  elseif type(r.output) == "string" then
    content = r.output
  elseif r.output ~= nil then
    content = r.output
  else
    content = ""
  end
  return {
    role = "tool",
    tool_call_id = r.id,
    name = r.name,
    content = content,
    error = r.error,
    completion_delivery = r.completion_delivery,
  }
end

-- construct(id, params, emit, deps) -> instance
function M.construct(id, params, emit, deps)
  params = params or {}
  deps = deps or {}

  local function sign(message)
    message.from = id
    return message
  end

  local instance = { id = id }

  -- deliver(activation) -> completion (routing.lua, the kernel⇄factory
  -- contract). Single input: fires per ToolHandle. Synchronous — adapt the
  -- aggregated results into a ProviderInput turn and return a successful
  -- completion (the kernel then emits mag.Unit along any dependency edges).
  function instance.deliver(activation)
    activation = activation or {}
    local message = ((activation.messages or {})[1] or {}).message or {}
    local value = type(message.value) == "table" and message.value or {}
    local results = message.results or value.results or {}
    local contents, projectable, positions = {}, {}, {}
    for i, r in ipairs(results) do
      r = r or {}
      local value
      if type(r.error) == "string" and r.error ~= "" then
        value = "[tool error] " .. r.error
      elseif r.output ~= nil then
        value = r.output
      else
        value = ""
      end
      if is_image_media(value) then
        contents[i] = value
      else
        projectable[#projectable + 1] = { value = value, output_path = r.output_path }
        positions[#positions + 1] = i
      end
    end
    for index, content in ipairs(model_context.project(projectable)) do
      contents[positions[index]] = content
    end
    local messages = {}
    for i, r in ipairs(results) do
      local message = to_message(r)
      message.content = contents[i]
      messages[i] = message
    end
    -- Keep the canonical ProviderInput value and routing messages aligned. The
    -- provider boundary consumes only `messages` when recording model context,
    -- so this persisted transport envelope is not a second wire copy.
    emit(sign({ kind = "generic-provider.ProviderOut",
      value = { content = messages }, messages = messages }))
    return { status = "ok" }
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
