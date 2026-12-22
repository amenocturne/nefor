-- A prompt asks for one text answer. Each visit adds a turn to this node's
-- conversation. The provider reads it from recorded facts, not from MAG.
--
--   prompt -> recorded user message -> provider -> recorded turn end -> result
local conversation = require("nefor.conversation_protocol")
local approval = require("nefor.tool_approval")
local model = require("runtime.mag-model-turn")
local optional = model.optional
local M = { name = "mag-model" }

local function followup(nudges, projection)
  local entries, slots, messages = {}, {}, {}
  for i, nudge in ipairs(nudges) do
    local value = nudge.value
    if nudge.constructor == "Person" then
      messages[i] = { role = "user", content = value.text }
    else
      entries[#entries + 1] = { value = value.text, output_path = optional(value.output_path) }
      slots[#entries] = i
    end
  end
  if #entries > 0 then
    local projected = projection.project_tool_contents_with_budgets(entries)
    for index, slot in ipairs(slots) do
      local value = nudges[slot].value
      messages[slot] = { role = "user", content = value.before .. projected[index] .. value.after,
        input_cause = conversation.input_cause.internal_async_completion }
    end
  end
  return messages
end

local function prompt(input, projection)
  local value = input.value
  if input.constructor == "Left" then
    return { { role = "user", content = value } }
  elseif input.constructor == "Messages" then
    return value.messages
  elseif input.constructor == "Projected" then
    return { { role = "user", content = value.content } }
  elseif input.constructor == "Followup" then
    return followup(value, projection)
  elseif input.constructor == "Begin" then
    local messages = {}
    for i, message in ipairs(value.messages) do
      messages[i] = { role = "user", content = message.content, submission_ids = message.submission_ids,
        delivery_id = optional(message.delivery_id), input_cause = optional(message.input_cause),
        authored_prompt = optional(message.authored_prompt) }
    end
    return messages, value.selection
  end
end

function M.new(publish, projection)
  local actor = { name = M.name, kind = "graph.node.model_prompt" }

  local function done(fire, result)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, output = { wire = "nefor.agent.Result", value = result } }
  end

  local function advance(node)
    while not node.turn and #node.queue > 0 do
      local slot = table.remove(node.queue, 1)
      local fire = slot.fire
      if slot.result then
        done(fire, slot.result)
      else
        local messages, selection = prompt(fire.input, projection)
        local policy, err = approval.from_mag(fire.params.tool_approval_policy)
        if messages and #messages > 0 and policy then
          model.input(node, fire, selection or fire.params, policy, messages)
        else
          done(fire, model.failure(err or "model-prompt requires a user message"))
        end
      end
    end
  end

  function actor.fire(node, fire)
    node.queue[#node.queue + 1] = { fire = fire }
    advance(node)
  end

  function actor.normalize(result, observed)
    if #observed > 0 or result.finish_reason == "tool_calls"
        or (type(result.tool_calls) == "table" and next(result.tool_calls)) then
      return nil, "model-prompt received unexpected tool calls"
    end
  end

  function actor.finished(node, fire, result)
    done(fire, result)
    advance(node)
  end

  function actor.interrupt(node)
    for _, slot in ipairs(node.queue) do slot.result = model.failure("model-prompt interrupted") end
    if node.turn and node.turn.phase ~= "closing" then model.stop(node, "model-prompt interrupted", true) end
  end

  return model.receiver(publish, actor)
end

return M
