-- What a model is told, as messages for its conversation: prompts, nudges and what
-- the tools returned.
local causes = require("nefor.conversation_protocol").input_cause
local facts = require("libs.conversation-facts")
local model_context = require("libs.model-context")

local M = {}

local function optional(field)
  if field.present then return field.value end
end

-- Add nudges after `messages`, the results of the tools of the same round. One
-- request has room for so much: the results and what the workflows of the nudges
-- returned share it, so a long one is cut. What the person said is never cut.
function M.with_nudges(messages, nudges)
  local entries, entry_of = {}, {}
  for i, message in ipairs(messages) do entries[i] = facts.tool_context_entry(message) end
  for i, nudge in ipairs(nudges) do
    if nudge.constructor == "InternalAsyncCompletion" then
      entries[#entries + 1] = { value = nudge.value.text, output_path = optional(nudge.value.output_path) }
      entry_of[i] = #entries
    end
  end
  local shortened, budgets = model_context.project_tool_contents_with_budgets(entries)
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
function on.Followup(nudges) return M.with_nudges({}, nudges) end

-- A task that isn't text. The messages it was turned into travel beside it.
function on.Projected(task, metadata)
  return metadata[1].messages or { { role = "user", content = task.content } }
end

-- The prompt a firing brings.
function M.of(firing)
  return on[firing.input.constructor](firing.input.value, firing.metadata)
end

local function of_result(result)
  local message = { role = "tool", tool_call_id = result.id, name = result.name, error = result.error,
    completion_delivery = result.completion_delivery, output_path = result.output_path }
  if result.error ~= nil then return message end
  local output = result.output
  if output == nil then output = "" end
  message.full_tool_output_path = result.full_tool_output_path
  if model_context.is_image_media(output) or model_context.is_image_reference(output) then
    message.content, message.output_path = output, nil
  else
    message.content, message.original_size = model_context.prepare_text(output)
  end
  return message
end

-- The results of a turn's calls and the nudges that came with them, or an error
-- when they aren't the results of those calls: then the graph is wired wrong.
function M.of_results(calls, results, nudges)
  if #results < #calls then return nil, "Tool result batch has fewer results than pending calls" end
  if #results > #calls then return nil, "Tool result batch has more results than pending calls" end
  local messages = {}
  for i, call in ipairs(calls) do
    if results[i].id ~= call.id or results[i].name ~= call.name then
      return nil, ("Tool result batch entry %d does not match the pending call"):format(i)
    end
    messages[i] = of_result(results[i])
  end
  return M.with_nudges(messages, nudges)
end

return M
