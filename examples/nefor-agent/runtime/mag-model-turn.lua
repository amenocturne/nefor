-- Both model nodes write through one recorder per turn. Only the manager's
-- receipts advance the conversation; a provider terminal alone settles nothing.
--
--   input receipts -> request -> assistant receipts -> tools or turn end
local facts = require("libs.conversation-facts")
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local M = {}

function M.failure(message)
  return { constructor = "Error", value = {
    last_output = nefor.json.decode("null"),
    reason = { constructor = "ProviderError", value = {
      message = message, detail = { present = false, value = "" },
    } },
  } }
end

function M.optional(field)
  if field and field.present then return field.value end
end

function M.input(node, fire, selection, policy, messages, surface)
  local turn = node.turn
  if not turn then
    node.visits = node.visits + 1
    turn = { pending = {}, policy = policy, surface = surface }
    node.turn = turn
    local provenance = { run_id = fire.run_id, actor_id = fire.node_id,
      provider = selection.provider, model = selection.model, reasoning_effort = M.optional(selection.reasoning_effort) }
    turn.recorder = facts.new {
      conversation_id = node.id, turn_id = "turn:" .. node.visits, provenance = provenance,
      emit = function(fact)
        turn.pending[fact.event_id] = fact.kind
        if turn.phase == "input" and fact.kind == "message_completed" then turn.input_end = fact.event_id end
        node.publish(conversation.fact_append { fact = fact })
      end,
    }
    if node.visits == 1 then
      turn.recorder:create(provenance)
      if fire.params.system ~= "" then
        turn.recorder:seed_message { role = "system", content = fire.params.system }
      end
    end
    turn.recorder:start_turn()
  end
  turn.phase, turn.fire, turn.selection = "input", fire, selection
  turn.input_end, turn.watermark, turn.calls = nil, nil, nil
  turn.chunks, turn.observed = {}, {}
  for _, message in ipairs(messages) do
    turn.recorder:message(message, nil, message.role == "tool" and "continuation" or nil)
  end
end

local function invoke(node, turn)
  local selection = turn.selection
  node.attempt = node.attempt + 1
  turn.phase = "provider"
  turn.request = node.id .. ":attempt:" .. node.attempt
  node.publish(provider.invoke_requested {
    request_id = turn.request, conversation_id = node.id, context_watermark = turn.watermark,
    provider = selection.provider, model = selection.model, approval_policy = turn.policy,
    reasoning_effort = M.optional(selection.reasoning_effort), provider_options = selection.provider_options,
    tools = turn.surface and turn.surface.names, tool_specs = turn.surface and turn.surface.specs,
  })
end

local function assistant(turn)
  turn.message = turn.message or turn.recorder:start_message("assistant")
  return turn.message
end

function M.stop(node, reason, interrupted)
  local turn = node.turn
  if turn.request then
    local id = turn.request
    turn.request = nil
    node.publish(provider.cancel_requested { conversation_id = node.id, request_id = id,
      provider = turn.selection.provider })
  end
  local detail = { reason = reason }
  if turn.message then
    turn.recorder:interrupt_message(turn.message, detail)
    turn.message = nil
  end
  turn.result = M.failure(reason)
  if turn.phase == "closing" then return end
  turn.phase = "closing"
  -- The assistant may already be canonical even before its receipts arrive.
  -- Valid feedback consumes the batch in input; otherwise close it here.
  for _, call in ipairs(turn.calls or {}) do
    turn.recorder:message({ role = "tool", tool_call_id = call.id, name = call.name,
      error = "Tool result unavailable: " .. reason }, nil, "continuation")
  end
  turn.calls = nil
  if interrupted then turn.recorder:interrupt_turn(detail)
  else turn.recorder:fail_turn(detail) end
end

local function complete(node, body, normalize)
  local turn = node.turn
  local result = body.result or body
  if type(result) ~= "table" then return M.stop(node, "invalid provider completion") end
  if result.finish_reason == "error" or result.finish_reason == "interrupted" then
    return M.stop(node, tostring(result.error or result.finish_reason), result.finish_reason == "interrupted")
  end
  local calls, err = normalize(result, turn.observed, turn.surface)
  if err then return M.stop(node, err) end
  local streamed = table.concat(turn.chunks)
  local text = result.text
  if text == nil or text == "" then text = streamed end
  if type(text) ~= "string" or text:sub(1, #streamed) ~= streamed then
    return M.stop(node, "provider answer disagrees with streamed text")
  end
  local id = assistant(turn)
  turn.recorder:content(id, "text", text:sub(#streamed + 1))
  turn.recorder:finish_message(id, { role = "assistant", tool_calls = calls }, {
    model = body.model or turn.selection.model, duration_ms = body.duration_ms,
    usage = result.usage or body.usage, finish_reason = result.finish_reason,
    provider_context = result.provider_context or body.provider_context,
  })
  turn.message, turn.calls = nil, calls
  if calls then
    turn.phase = "calls"
  else
    turn.phase = "answer"
    turn.result = { constructor = "Ok", value = text }
  end
end

local function response(node, body, normalize)
  local turn = node.turn
  if not turn or not turn.request or turn.request ~= body.request_id
      or body.provider ~= turn.selection.provider then return end
  local event = body.event
  if body.kind == provider.invoke_rejected.kind then
    turn.request = nil
    M.stop(node, "provider invocation rejected: " .. tostring(body.code))
  elseif event == "tool_call" then
    turn.observed[#turn.observed + 1] = body
  elseif event == "text_delta" or event == "reasoning_delta" then
    if type(body.text) ~= "string" or body.text == "" then return end
    local text = event == "text_delta"
    if text then turn.chunks[#turn.chunks + 1] = body.text end
    turn.recorder:content(assistant(turn), text and "text" or "reasoning", body.text)
  elseif event == "completed" or event == "result" then
    turn.request = nil
    complete(node, body, normalize)
  elseif event == "failed" or event == "error" or event == "interrupted" then
    turn.request = nil
    local err = body.error
    local message = type(err) == "table" and (err.message or err.code) or err
    M.stop(node, tostring(body.message or message or event), event == "interrupted")
  end
end

function M.receiver(publish, actor)
  local runs, conversations, sequence = {}, {}, 0

  local function receipt(event, rejection)
    local node = conversations[event.conversation_id]
    local turn = node and node.turn
    local kind = turn and turn.pending[event.event_id]
    if not kind or (not rejection and event.kind ~= kind) then return end
    turn.pending[event.event_id] = nil
    if rejection then
      M.stop(node, "conversation fact rejected: " .. rejection)
    elseif event.event_id == turn.input_end then
      turn.watermark = event.sequence
    end
    -- Also wait for earlier writes: a terminal receipt alone cannot turn
    -- a rejected message into a successful answer.
    if next(turn.pending) then return end
    if turn.phase == "closing" then
      node.turn = nil
      if turn.fire then actor.finished(node, turn.fire, turn.result) end
    elseif turn.phase == "answer" then
      turn.phase = "closing"
      turn.recorder:complete_turn()
    elseif turn.phase == "calls" then
      local fire = turn.fire
      turn.phase, turn.fire = "feedback", nil
      actor.calls(fire, turn.calls)
    elseif turn.phase == "input" then
      if not turn.watermark then return M.stop(node, "missing input watermark") end
      invoke(node, turn)
    end
  end

  return function(body)
    local nodes = runs[body.run_id]
    local node = nodes and nodes[body.node_id]
    if body.kind == actor.kind then
      if not node then
        nodes = nodes or {}
        runs[body.run_id] = nodes
        sequence = sequence + 1
        node = { id = actor.name .. ":" .. body.run_id .. ":" .. sequence, visits = 0,
          attempt = 0, queue = {}, seen = {}, publish = publish }
        nodes[body.node_id] = node
        conversations[node.id] = node
      end
      if node.seen[body.firing_id] then return end
      node.seen[body.firing_id] = true
      actor.fire(node, body)
    elseif node and body.kind == "graph.node.signal" and actor.signal then
      actor.signal(node, body)
    elseif node and body.kind == "graph.node.cancel" then
      if body.reason == "retired" then
        conversations[node.id] = nil
        nodes[body.node_id] = nil
        if not next(nodes) then runs[body.run_id] = nil end
      end
      actor.interrupt(node)
    elseif body.kind == conversation.fact_recorded.kind then
      receipt(body.event)
    elseif body.kind == conversation.fact_rejected.kind then
      receipt(body, body.code)
    elseif body.kind == provider.event.kind or body.kind == provider.invoke_rejected.kind then
      local owner = conversations[body.conversation_id]
      if owner then response(owner, body, actor.normalize) end
    end
  end
end

return M
