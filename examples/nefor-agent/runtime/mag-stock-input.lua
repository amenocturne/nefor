-- Resolve a model node against the launch snapshot and translate each fresh
-- prompt into recorder messages. The session already created the root; the
-- model records its turns there, creating only its own worker conversations.
local approval = require("nefor.tool_approval")
local compaction = require("nefor.compaction_policy")
local conversation = require("nefor.conversation_protocol")
local json = require("nefor.json_copy")
local model_context = require("libs.model-context")
local M = {}

local function identifier(value)
  return type(value) == "string" and value ~= ""
end

local function optional(field)
  if field.present then return field.value end
end

local function binding(field)
  return type(field) == "table" and type(field.present) == "boolean"
    and type(field.value) == "string" and field.present == (field.value ~= "")
end

local function selection(source, profile)
  if type(source) ~= "table" or not identifier(source.provider) or not identifier(source.model) then
    return nil, "model-turn requires a provider and model"
  end
  local effort = source.reasoning_effort
  if profile then effort = { present = effort ~= nil, value = effort or "" } end
  if not binding(effort) then return nil, "invalid reasoning_effort binding" end
  local options = source.provider_options
  if options ~= nil and (type(options) ~= "table" or json.is_array(options)) then
    return nil, "provider_options must be an object"
  end
  return { provider = source.provider, model = source.model, reasoning_effort = effort,
    provider_options = options or {} }
end

function M.resolve(fire)
  local params, context = fire.params, fire.context
  if type(params) ~= "table" or type(context) ~= "table" then return nil, "missing model-turn context" end
  local policy, err = approval.from_mag(params.tool_approval_policy)
  if not policy then return nil, err end
  if not binding(params.model_profile) then return nil, "invalid model_profile binding" end
  local profile = optional(params.model_profile)
  local snapshot = context.model_snapshot
  local source = params
  if profile then
    if type(snapshot) ~= "table" then return nil, "model profile " .. string.format("%q", profile) .. " requires a run model_snapshot" end
    source = type(snapshot.profiles) == "table" and snapshot.profiles[profile]
    if not source then return nil, "model profile " .. string.format("%q", profile) .. " is absent from the run model_snapshot" end
  end
  local selected, selection_error = selection(source, profile)
  if not selected then return nil, selection_error end
  local root_id = context.conversation_id
  if not identifier(root_id) then
    if params.root_conversation then return nil, "missing root conversation_id" end
    root_id = (identifier(context.session_id) and context.session_id or "sessionless") .. "/" .. fire.run_id
  end
  local id = params.root_conversation and root_id or params.conversation_id
  if not identifier(id) then id = root_id .. "/turns/" .. fire.run_id .. "/actors/" .. fire.node_id end
  local root = id == root_id
  local raw = source.compaction_policy
  if root and type(snapshot) == "table" then raw = snapshot.compaction_policy end
  -- The config VM decodes Unit to JSON null, not Lua nil.
  if type(raw) == "table" and raw.constructor == "Disabled" and raw.value == nefor.json.decode("null") then
    raw = json.copy(raw)
    raw.value = nil
  end
  local compact, compact_error = compaction.lower(raw)
  if not compact then return nil, compact_error end
  if fire.input.constructor == "Begin" then
    local start = fire.input.value
    if type(start) ~= "table" or not identifier(start.turn_id) or math.type(start.occurrence) ~= "integer" then
      return nil, "invalid model turn start"
    end
    selected, selection_error = selection(start.selection)
    if not selected then return nil, selection_error end
  end
  return { conversation_id = id, root = root, selection = selected, policy = policy,
    compaction_policy = compact, system = params.system }
end

local function followup(nudges)
  local entries, slots, messages = {}, {}, {}
  for i, nudge in ipairs(nudges) do
    local value = nudge.value
    if nudge.constructor == "Person" then
      messages[i] = { role = "user", content = value.text }
    elseif nudge.constructor == "InternalAsyncCompletion" then
      entries[#entries + 1] = { value = value.text, output_path = optional(value.output_path) }
      slots[#entries] = i
    else
      return nil, "unknown turn nudge"
    end
  end
  if #entries > 0 then
    local projected = model_context.project_tool_contents_with_budgets(entries)
    for index, slot in ipairs(slots) do
      local value = nudges[slot].value
      messages[slot] = { role = "user", content = value.before .. projected[index] .. value.after,
        input_cause = conversation.input_cause.internal_async_completion }
    end
  end
  return messages
end

function M.messages(fire)
  local input = fire.input
  local value = input.value
  if fire.params.live_report and input.constructor ~= "Begin" and input.constructor ~= "Steer" then
    return nil, "live report requires a Begin occurrence"
  end
  if input.constructor == "Begin" or input.constructor == "Steer" then
    if type(value.messages) ~= "table" or #value.messages == 0 then return nil, "empty model turn start" end
    local messages = {}
    for i, message in ipairs(value.messages) do
      messages[i] = { role = "user", content = message.content, submission_ids = message.submission_ids,
        delivery_id = optional(message.delivery_id), input_cause = optional(message.input_cause),
        authored_prompt = optional(message.authored_prompt) }
    end
    return messages
  elseif input.constructor == "Left" then
    return { { role = "user", content = value } }
  elseif input.constructor == "Followup" then
    if #value == 0 then return nil, "empty model followup" end
    return followup(value)
  elseif input.constructor == "Messages" then
    return value.messages
  elseif input.constructor == "Projected" then
    -- ProviderInput.content alone represents only the first adapter component.
    -- Keep native structured content and media in the order the adapter chose.
    local evidence = fire.metadata and fire.metadata[1]
    local messages = evidence and evidence.messages
    if messages == nil then return { { role = "user", content = value.content } } end
    if type(messages) ~= "table" or #messages == 0 then return nil, "invalid projected messages" end
    return messages
  end
  return nil, "expected a fresh model-turn prompt"
end

return M
