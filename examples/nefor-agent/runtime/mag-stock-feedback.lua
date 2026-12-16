-- Prepare the live ToolHandle without writing any facts. The turn recorder
-- settles the whole validated batch once, before the next provider request.
local model = require("runtime.mag-model-turn")
local context = require("libs.model-context")
local facts = require("libs.conversation-facts")
local causes = require("nefor.conversation_protocol").input_cause
local json = require("nefor.json_copy")

local function prepare(result)
  if type(result) ~= "table" or json.is_array(result)
      or not model.identifier(result.id) or not model.identifier(result.name) then
    return nil, "must be an object with a tool call id and name"
  end
  if result.error ~= nil and type(result.error) ~= "string" then return nil, "has a non-string error" end
  if result.output_path ~= nil and type(result.output_path) ~= "string" then
    return nil, "has a non-string output path"
  end
  local delivery = result.completion_delivery
  if delivery ~= nil and delivery ~= "sync" and delivery ~= "async" then
    return nil, "has an invalid completion delivery"
  end
  local message = { role = "tool", tool_call_id = result.id, name = result.name,
    error = result.error, completion_delivery = delivery }
  if result.error ~= nil then
    message.output_path = result.output_path
    return message
  end
  local path = result.full_tool_output_path
  if model.identifier(path) then message.full_tool_output_path = path end
  local output = result.output
  if output == nil then output = "" end
  if context.is_image_media(output) or context.is_image_reference(output) then
    message.content = output
  else
    message.output_path = result.output_path
    message.content, message.original_size = context.prepare_text(output)
  end
  return message
end

-- Tool bodies and workflow completions share the continuation budget. Person
-- messages and the framing around the workflow body don't consume it.
local function following(messages, nudges)
  local slots, entries = {}, {}
  for i, nudge in ipairs(nudges) do
    if nudge.constructor == "InternalAsyncCompletion" then
      if #entries == 0 then
        for j, message in ipairs(messages) do entries[j] = facts.tool_context_entry(message) end
      end
      local value = nudge.value
      entries[#entries + 1] = { value = value.text,
        output_path = value.output_path.present and value.output_path.value or nil }
      slots[i] = #entries
    elseif nudge.constructor ~= "Person" then
      return nil, "invalid turn nudge"
    end
  end
  local projected, budgets
  if #entries > 0 then
    projected, budgets = context.project_tool_contents_with_budgets(entries)
    for i, message in ipairs(messages) do message.context_budget = budgets[i] end
  end
  for i, nudge in ipairs(nudges) do
    local value = nudge.value
    messages[#messages + 1] = slots[i] and { role = "user", input_cause = causes.internal_async_completion,
      content = value.before .. projected[slots[i]] .. value.after }
      or { role = "user", content = value.text }
  end
  return messages
end

return function(node, fire)
  local input = fire.input
  local calls = node.turn and node.turn.calls
  if input.constructor ~= "Right" or not calls then return nil, "no outstanding tool batch" end
  local round = input.value
  local results = round.feedback.results
  if type(results) ~= "table" then
    return nil, "Expected the tool executor's result batch to continue the provider turn"
  end
  if not json.is_array(results) or not model.list(results) then
    return nil, "Tool result batch must be an ordered array"
  end
  if #results < #calls then return nil, "Tool result batch has fewer results than pending calls" end
  if #results > #calls then return nil, "Tool result batch has more results than pending calls" end
  local origin = fire.metadata and fire.metadata[1]
  local control = origin and origin.control_metadata
  local refs = control and control.tool_result_refs
  if refs and (not model.list(refs) or #refs ~= #calls) then return nil, "invalid tool result references" end
  local messages = {}
  for i, call in ipairs(calls) do
    local message, err = prepare(results[i])
    if not message then return nil, ("Tool result batch entry %d %s"):format(i, err) end
    local ref = refs and refs[i]
    if message.tool_call_id ~= call.id or message.name ~= call.name
        or (refs and (type(ref) ~= "table" or ref.index ~= i or ref.conversation_id ~= node.id
          or ref.tool_call_id ~= call.id)) then
      return nil, ("Tool result batch entry %d does not match the pending call"):format(i)
    end
    messages[i] = message
  end
  return following(messages, round.following)
end
