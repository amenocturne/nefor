-- What a model is told, as messages for its conversation: prompts, nudges and what
-- the tools returned.
local causes = require("nefor.conversation_protocol").input_cause
local facts = require("libs.conversation-facts")
local image_media = require("nefor.image_media")

local M = {}

-- `model_context` in these functions says how much a model reads (libs/model-context.lua).

local function optional(field)
  if field.present then return field.value end
end

-- Add nudges after `messages`, the results of the tools of the same round. One
-- request has room for so much: the results and what the workflows of the nudges
-- returned share it, so a long one is cut. What the person said is never cut.
function M.with_nudges(messages, nudges, model_context)
  local entries, entry_of = {}, {}
  for i, message in ipairs(messages) do entries[i] = facts.tool_context_entry(message) end
  for i, nudge in ipairs(nudges) do
    if nudge.constructor == "InternalAsyncCompletion" then
      entries[#entries + 1] = { value = nudge.value.text, output_path = optional(nudge.value.output_path) }
      entry_of[i] = #entries
    end
  end
  local shortened, budgets = model_context.project_tool_contents(entries)
  -- The conversation keeps a result whole, with the room it had.
  for i, message in ipairs(messages) do message.context_budget = budgets[i] end
  for i, nudge in ipairs(nudges) do
    local said = nudge.value
    messages[#messages + 1] = entry_of[i]
      and { role = "user", content = said.before .. shortened[entry_of[i]] .. said.after,
        input_cause = causes.internal_async_completion }
      or { role = "user", content = said.text }
  end
  return messages
end

local function from_host(prompt)
  return { role = "user", content = prompt.content, submission_ids = prompt.submission_ids,
    delivery_id = optional(prompt.delivery_id), input_cause = optional(prompt.input_cause),
    authored_prompt = optional(prompt.authored_prompt) }
end

local on = {}

-- What the person wrote, from the lead's host (lua/libs/agentic-loop).
function on.Begin(start)
  local messages = {}
  for i, prompt in ipairs(start.messages) do messages[i] = from_host(prompt) end
  return messages
end
on.Steer = on.Begin

function on.Left(text) return { { role = "user", content = text } } end
function on.Messages(value) return value.messages end
function on.Followup(nudges, model_context) return M.with_nudges({}, nudges, model_context) end

-- The prompt a firing brings.
function M.of(firing, model_context)
  return on[firing.input.constructor](firing.input.value, model_context)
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

-- A round's replies in the order of its calls. The draft of a typed answer has given some of
-- them, by the place of the call; the others are the results of the tools.
function M.in_call_order(calls, draft_replies, results)
  local replies, next_result = {}, 1
  for i in ipairs(calls) do
    replies[i] = draft_replies[i]
    if not replies[i] then
      replies[i], next_result = results[next_result], next_result + 1
    end
  end
  return replies
end

-- The results of a turn's calls and the nudges that came with them, or an error
-- when they aren't the results of those calls: then the graph is wired wrong.
function M.of_results(calls, results, nudges, model_context)
  local messages = {}
  for i, call in ipairs(calls) do
    if results[i].id ~= call.id or results[i].name ~= call.name then
      return nil, ("Tool result batch entry %d does not match the pending call"):format(i)
    end
    messages[i] = of_result(results[i], model_context)
  end
  return M.with_nudges(messages, nudges, model_context)
end

return M
