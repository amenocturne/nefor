-- What a model is told, as messages for its conversation: prompts and what the tools
-- returned.
local facts = require("libs.conversation-facts")
local image_media = require("nefor.image_media")

local M = {}

-- `model_context` in these functions says how much a model reads (libs/model-context.lua).

local function optional(field)
  if field.present then return field.value end
end

-- The results of the tools of one round get the room that one request has for them. The
-- conversation keeps a result whole, with the room it had.
local function share_room(messages, model_context)
  local entries = {}
  for i, message in ipairs(messages) do entries[i] = facts.tool_context_entry(message) end
  local _, budgets = model_context.project_tool_contents(entries)
  for i, message in ipairs(messages) do message.context_budget = budgets[i] end
  return messages
end

local function from_host(prompt)
  return { role = "user", content = prompt.content, submission_ids = prompt.submission_ids,
    delivery_id = optional(prompt.delivery_id), input_cause = optional(prompt.input_cause),
    authored_prompt = optional(prompt.authored_prompt) }
end

-- What the person wrote, from the lead's host (lua/libs/agentic-loop).
function M.of_person(prompts)
  local messages = {}
  for i, prompt in ipairs(prompts) do messages[i] = from_host(prompt) end
  return messages
end

local function of_result(result, model_context)
  local message = { role = "tool", tool_call_id = result.id, name = result.name,
    completion_delivery = result.completion_delivery, output_path = result.output_path }
  if result.error ~= nil then
    message.error, message.original_size = facts.cut_error(model_context, result.error)
    return message
  end
  local output = result.output
  if output == nil then output = "" end
  message.full_tool_output_path = result.full_tool_output_path
  if image_media.is_image_media(output) or image_media.is_image_reference(output) then
    message.content, message.output_path = output, nil
  else
    message.content, message.original_size = model_context.prepare_text(output)
  end
  return message
end

-- The results of a turn's calls, or an error when they aren't the results of those calls: then the graph is wired wrong.
function M.of_results(calls, results, model_context)
  local messages = {}
  for i, call in ipairs(calls) do
    if results[i].id ~= call.id or results[i].name ~= call.name then
      return nil, ("Tool result batch entry %d does not match the pending call"):format(i)
    end
    messages[i] = of_result(results[i], model_context)
  end
  return share_room(messages, model_context)
end

return M
