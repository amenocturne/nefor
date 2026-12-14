-- A prompt asks for one text answer. Each visit adds a turn to this node's
-- conversation. The provider reads it from recorded facts, not from MAG.
--
--   prompt -> recorded user message -> provider -> recorded turn end -> result
local facts = require("libs.conversation-facts")
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local approval = require("nefor.tool_approval")
local model_context = require("libs.model-context")
local M = { name = "mag-model" }

local function failure(message)
  return { constructor = "Error", value = {
    last_output = nefor.json.decode("null"),
    reason = { constructor = "ProviderError", value = {
      message = message, detail = { present = false, value = "" },
    } },
  } }
end

local function optional(field)
  if field and field.present then return field.value end
end

local function followup(nudges)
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
    local projected = model_context.project_tool_contents_with_budgets(entries)
    for index, slot in ipairs(slots) do
      local value = nudges[slot].value
      messages[slot] = { role = "user", content = value.before .. projected[index] .. value.after,
        input_cause = conversation.input_cause.internal_async_completion }
    end
  end
  return messages
end

local function prompt(input)
  local value = input.value
  if input.constructor == "Left" then
    return { { role = "user", content = value } }
  elseif input.constructor == "Projected" then
    return { { role = "user", content = value.content } }
  elseif input.constructor == "Followup" then
    return followup(value)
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

local function assistant(turn)
  turn.message = turn.message or turn.recorder:start_message("assistant")
  return turn.message
end

local function stop(turn, reason, interrupted)
  local detail = { reason = reason }
  if turn.message then
    turn.recorder:interrupt_message(turn.message, detail)
    turn.message = nil
  end
  turn.result = failure(reason)
  if interrupted then turn.recorder:interrupt_turn(detail)
  else turn.recorder:fail_turn(detail) end
end

local function complete(turn, body)
  local result = body.result or body
  if type(result) ~= "table" then return stop(turn, "invalid provider completion") end
  if turn.unexpected_call or result.finish_reason == "tool_calls"
      or (type(result.tool_calls) == "table" and next(result.tool_calls)) then
    return stop(turn, "model-prompt received unexpected tool calls")
  end
  local streamed = table.concat(turn.chunks)
  local text = result.text
  if text == nil or text == "" then text = streamed end
  if type(text) ~= "string" or text:sub(1, #streamed) ~= streamed then
    return stop(turn, "provider answer disagrees with streamed text")
  end
  local id = assistant(turn)
  turn.recorder:content(id, "text", text:sub(#streamed + 1))
  turn.recorder:finish_message(id, { role = "assistant" }, {
    model = body.model or turn.selection.model, duration_ms = body.duration_ms,
    usage = result.usage or body.usage, finish_reason = result.finish_reason,
    provider_context = result.provider_context or body.provider_context,
  })
  turn.message = nil
  turn.result = { constructor = "Ok", value = text }
  turn.recorder:complete_turn()
end

local function response(turn, body)
  if not turn or not turn.request or turn.request ~= body.request_id
      or body.provider ~= turn.selection.provider then return end
  local event = body.event
  if body.kind == provider.invoke_rejected.kind then
    turn.request = nil
    stop(turn, "provider invocation rejected: " .. body.code)
  elseif event == "tool_call" then
    -- Native calls arrive separately and need not appear on the terminal.
    turn.unexpected_call = body
  elseif event == "text_delta" or event == "reasoning_delta" then
    if type(body.text) ~= "string" or body.text == "" then return end
    local text = event == "text_delta"
    if text then turn.chunks[#turn.chunks + 1] = body.text end
    turn.recorder:content(assistant(turn), text and "text" or "reasoning", body.text)
  elseif event == "completed" or event == "result" then
    turn.request = nil
    complete(turn, body)
  elseif event == "failed" or event == "error" or event == "interrupted" then
    turn.request = nil
    local err = body.error
    local message = type(err) == "table" and (err.message or err.code) or err
    stop(turn, tostring(body.message or message or event), event == "interrupted")
  end
end

function M.new(publish)
  local runs, conversations, sequence = {}, {}, 0

  local function done(fire, result)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, output = { wire = "nefor.agent.Result", value = result } }
  end

  local function start(node, fire, messages, selection, policy)
    node.visits = node.visits + 1
    local turn = { fire = fire, selection = selection, policy = policy, pending = {}, chunks = {} }
    node.turn = turn
    local provenance = { run_id = fire.run_id, actor_id = fire.node_id,
      provider = selection.provider, model = selection.model, reasoning_effort = optional(selection.reasoning_effort) }
    turn.recorder = facts.new {
      conversation_id = node.id, turn_id = "turn:" .. node.visits, provenance = provenance,
      emit = function(fact)
        turn.pending[fact.event_id] = fact.kind
        if fact.kind == "message_completed" and not turn.watermark then turn.input_end = fact.event_id end
        publish(conversation.fact_append { fact = fact })
      end,
    }
    if node.visits == 1 then
      turn.recorder:create(provenance)
      if fire.params.system ~= "" then
        turn.recorder:seed_message { role = "system", content = fire.params.system }
      end
    end
    turn.recorder:start_turn()
    for _, message in ipairs(messages) do turn.recorder:message(message) end
  end

  local function advance(node)
    while not node.turn and #node.queue > 0 do
      local slot = table.remove(node.queue, 1)
      local fire = slot.fire
      if slot.result then
        done(fire, slot.result)
      else
        local messages, selection = prompt(fire.input)
        local policy, err = approval.from_mag(fire.params.tool_approval_policy)
        if messages and #messages > 0 and policy then
          start(node, fire, messages, selection or fire.params, policy)
        else
          done(fire, failure(err or "model-prompt requires a user message"))
        end
      end
    end
  end

  local function detach(node)
    local turn = node.turn
    if not turn.request then return end
    local id = turn.request
    turn.request = nil
    publish(provider.cancel_requested { conversation_id = node.id, request_id = id,
      provider = turn.selection.provider })
  end

  local function receipt(event, rejection)
    local node = conversations[event.conversation_id]
    local turn = node and node.turn
    local kind = turn and turn.pending[event.event_id]
    if not kind or (not rejection and event.kind ~= kind) then return end
    turn.pending[event.event_id] = nil
    if rejection then
      local reason = "conversation fact rejected: " .. rejection
      if not turn.result then
        detach(node)
        stop(turn, reason)
      else
        turn.result = failure(reason)
      end
    elseif event.event_id == turn.input_end then
      turn.watermark = event.sequence
    end
    -- Also wait for earlier writes: a terminal receipt alone cannot turn
    -- a rejected message into a successful answer.
    if next(turn.pending) then return end
    if turn.result then
      node.turn = nil
      done(turn.fire, turn.result)
      advance(node)
    elseif not turn.request and turn.watermark then
      local selection = turn.selection
      turn.request = node.id .. ":attempt:" .. node.visits
      publish(provider.invoke_requested {
        request_id = turn.request, conversation_id = node.id, context_watermark = turn.watermark,
        provider = selection.provider, model = selection.model, approval_policy = turn.policy,
        reasoning_effort = optional(selection.reasoning_effort), provider_options = selection.provider_options,
      })
    end
  end

  local function cancel(body)
    local nodes = runs[body.run_id]
    local node = nodes and nodes[body.node_id]
    if not node then return end
    if body.reason == "retired" then
      conversations[node.id] = nil
      nodes[body.node_id] = nil
      if not next(nodes) then runs[body.run_id] = nil end
    else
      for _, slot in ipairs(node.queue) do slot.result = failure("model-prompt interrupted") end
    end
    if node.turn and not node.turn.result then
      detach(node)
      stop(node.turn, "model-prompt interrupted", true)
    end
  end

  return function(body)
    if body.kind == "graph.node.model_prompt" then
      local nodes = runs[body.run_id] or {}
      runs[body.run_id] = nodes
      local node = nodes[body.node_id]
      if not node then
        sequence = sequence + 1
        node = { id = M.name .. ":" .. body.run_id .. ":" .. sequence, visits = 0, queue = {}, seen = {} }
        nodes[body.node_id] = node
        conversations[node.id] = node
      end
      if node.seen[body.firing_id] then return end
      node.seen[body.firing_id] = true
      node.queue[#node.queue + 1] = { fire = body }
      advance(node)
    elseif body.kind == "graph.node.cancel" then
      cancel(body)
    elseif body.kind == conversation.fact_recorded.kind then
      receipt(body.event)
    elseif body.kind == conversation.fact_rejected.kind then
      receipt(body, body.code)
    elseif body.kind == provider.event.kind or body.kind == provider.invoke_rejected.kind then
      local node = conversations[body.conversation_id]
      if node then response(node.turn, body) end
    end
  end
end

return M
