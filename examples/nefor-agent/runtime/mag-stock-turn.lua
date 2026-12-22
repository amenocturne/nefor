-- A prompt opens a turn. ToolCalls answers its firing, but the turn stays
-- open until Right brings back the ordered results. Later prompts wait in
-- arrival order; controls and feedback never wait behind a later prompt.
local model = require("runtime.mag-model-turn")
local input = require("runtime.mag-stock-input")
local tools = require("runtime.mag-stock-tools")
local compaction = require("runtime.mag-stock-compaction")
local M = { name = "mag-stock-turn" }

local function steer(turn, messages)
  if not turn or turn.phase == "answer" or turn.phase == "closing" or turn.stopping then return end
  turn.steer = turn.steer or {}
  turn.deliveries = turn.deliveries or {}
  for _, message in ipairs(messages) do
    local id = message.delivery_id
    if not id or not turn.deliveries[id] then
      turn.steer[#turn.steer + 1] = message
      if id then turn.deliveries[id] = true end
    end
  end
end

local function resume(node, turn, fire, messages)
  for _, message in ipairs(turn.steer or {}) do messages[#messages + 1] = message end
  turn.steer = nil
  model.input(node, fire, node.selection, turn.policy, messages, turn.surface)
end

function M.new(publish, deps)
  local actor = { name = M.name, kind = "mag.model_turn", normalize = model.normalize,
    compaction = compaction.new(publish, deps) }

  local function done(fire, constructor, value, metadata)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, metadata = metadata,
      output = { wire = "nefor.llm.TurnOutput", value = { constructor = constructor, value = value } } }
  end

  local function terminal(fire, occurrence, result, reason)
    local value = reason and { reason = reason } or result
    if fire.params.live_report and occurrence ~= nil then
      return done(fire, "Report", { occurrence, { constructor = reason and "Cancelled" or "Settled", value = value } })
    end
    done(fire, reason and "Cancelled" or "Finished", value)
  end

  local function advance(node)
    while not node.turn and #node.queue > 0 do
      local slot = table.remove(node.queue, 1)
      local fire, settings = slot.fire, slot.settings
      if slot.cancelled then
        terminal(fire, settings.occurrence, nil, slot.cancelled)
      else
        -- An explicit host start supplies its own generation choice. Once
        -- admitted, only Options may change what the next round will use.
        if fire.input.constructor == "Begin" or not node.selection then node.selection = settings.selection end
        model.input(node, fire, node.selection, settings.policy, slot.messages, slot.surface, settings)
      end
    end
  end

  function actor.finished(node, fire, result, turn)
    if turn.firing_error then
      return publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
        firing_id = fire.firing_id, error = turn.firing_error }
    end
    -- Only a requested stop cancels the firing. A provider interruption
    -- still interrupts the recorded turn, but settles the graph with Error.
    local cancellation = not turn.provider_interrupted and turn.interruption
    if not turn.reported then terminal(fire, turn.occurrence, result, cancellation) end
    advance(node)
  end

  local function cancel(node, reason)
    local turn = node.turn
    model.stop(node, reason, true)
    -- The host can observe cancellation as soon as we submit the interruption.
    -- Keep the turn open until its receipts release the next queued Begin.
    if turn.fire.params.live_report and turn.occurrence ~= nil and not turn.awaiting_checkpoint then
      turn.reported = true
      terminal(turn.fire, turn.occurrence, nil, reason)
    end
  end

  function actor.after_siblings(node, turn)
    turn.phase = "self"
    actor.compaction.after_siblings(node, function()
      resume(node, turn, turn.fire, turn.following or {})
      turn.following = nil
    end, function(err) model.stop(node, err) end)
  end

  function actor.calls(fire, calls, node, turn)
    if turn.compaction_round then
      local siblings, err = actor.compaction.split(node, calls)
      if not siblings then
        local messages = {}
        for i, call in ipairs(calls) do
          messages[i] = { role = "tool", name = call.name, tool_call_id = call.id, error = err }
        end
        turn.recorder:retry(err)
        return resume(node, turn, fire, messages)
      end
      turn.self_batch = #siblings < #calls
      -- Even self-only batches visit the inbox: a queued nudge belongs
      -- to the feedback firing, not to the next independent prompt.
      turn.calls = nefor.json.mark_array(siblings)
    end
    done(fire, "ToolCalls", { calls = turn.calls }, tools.metadata(node, turn))
  end

  function actor.retry(node, turn, reason)
    if turn.message then
      turn.recorder:interrupt_message(turn.message, { reason = reason }, "diagnostic")
      turn.message = nil
    end
    turn.recorder:retry("invalid_tool_call_arguments")
    resume(node, turn, turn.fire, { { role = "system", visibility = "diagnostic",
      content = reason .. ". No calls were executed. Retry the batch with valid JSON object arguments." } })
  end

  local function interrupt(node, reason, turn_id)
    for _, slot in ipairs(node.queue) do
      if not turn_id or slot.settings.turn_id == turn_id then slot.cancelled = reason end
    end
    local turn = node.turn
    if not turn or (turn_id and turn.turn_id ~= turn_id) or turn.phase == "closing" or turn.stopping then return end
    if turn.phase == "feedback" then
      -- The graph still owes us a Right. Preserve real results of calls that
      -- completed before cancellation rather than inventing a second batch.
      turn.stopping = reason
      return { cancel_group = turn.cancel_group, interruption = reason }
    else
      cancel(node, reason)
    end
  end

  function actor.interrupt(node, body)
    if body.reason == "retired" then
      if node.turn and node.turn.phase ~= "closing" then
        -- A retired graph cannot deliver feedback. Detached actions may still succeed.
        node.turn.calls = nil
        model.stop(node, body.reason, true)
      end
      return
    end
    interrupt(node, body.reason or "interrupted")
  end

  function actor.signal(node, body)
    if body.name == "steer" and type(body.message) == "table" and model.identifier(body.message.text) then
      steer(node.turn, { { role = "user", content = body.message.text } })
    end
  end

  local function feedback(node, fire)
    local round = fire.input.value
    local handle = round.feedback
    local unused = require("runtime.mag-result-index").unused
    local turn = node.turn
    if not turn or turn.phase ~= "feedback" then
      node.results.take(node.run_id, handle, node.id)
      unused(node, handle, "feedback_without_waiting_turn")
      return done(fire, "Finished", model.failure("no outstanding tool batch"))
    end
    turn.fire = fire
    local messages, err = tools.prepare(node, handle, round.following, deps.projection)
    if not messages then
      -- Invalid graph feedback fails the firing, not the provider. No part
      -- of the batch belongs in the conversation, including synthetic errors.
      unused(node, handle, "feedback_rejected")
      turn.calls, turn.firing_error = nil, err
      return model.stop(node, err)
    end
    local reason = turn.stopping
    for _, ref in ipairs(handle.results) do
      if ref.settlement.constructor == "Interrupted" then reason = reason or ref.settlement.value end
    end
    if reason or turn.self_batch then
      turn.following = {}
      for _, message in ipairs(messages) do
        if message.role == "tool" then turn.recorder:message(message, nil, "continuation")
        else turn.following[#turn.following + 1] = message end
      end
      turn.calls = nil
      if reason then return cancel(node, reason) end
      turn.phase = "siblings"
      if not next(turn.pending) then return actor.after_siblings(node, turn) end
      return
    end
    resume(node, turn, fire, messages)
  end

  function actor.fire(node, fire, bind)
    local kind, value = fire.input.constructor, fire.input.value
    local start = kind == "Begin" and value or nil
    local function reject(reason) terminal(fire, start and start.occurrence, model.failure(reason)) end
    if kind == "Options" then
      if type(value) == "table" and not model.identifier(value.model) then
        return reject("model must be a non-empty string")
      end
      if not model.selection(value) then return reject("invalid generation selection") end
      node.selection = value
      -- A Begin queued before these Options was built with the older choice.
      for _, slot in ipairs(node.queue) do slot.settings.selection = value end
      return done(fire, "OptionsApplied", value)
    elseif kind == "Right" then
      return feedback(node, fire)
    elseif kind == "StopTurn" or kind == "Cancel" or kind == "Steer" then
      local metadata
      if kind == "StopTurn" then metadata = interrupt(node, value.reason, value.turn_id)
      elseif kind == "Cancel" then metadata = interrupt(node, value)
      elseif node.turn and node.turn.turn_id == value.turn_id then
        if #value.messages > 0 then steer(node.turn, input.messages(fire, deps.projection)) end
      end
      return done(fire, "ControlAck", nefor.json.decode("null"), metadata)
    end
    local settings, err = input.resolve(fire)
    if not settings then return reject(err) end
    if node.visits == 0 then
      local bound, failure = bind(settings.conversation_id)
      if not bound then return reject(failure) end
      node.root = settings.root
    elseif settings.conversation_id ~= node.id then
      return reject("model conversation changed between visits")
    end
    local messages, problem = input.messages(fire, deps.projection)
    if not messages or #messages == 0 then return reject(problem or "expected a prompt") end
    local surface, failure = tools.surface(settings, fire, deps)
    if not surface then return reject(failure) end
    if start then
      settings.turn_id, settings.occurrence = start.turn_id, start.occurrence
    end
    node.queue[#node.queue + 1] = { fire = fire, settings = settings, messages = messages, surface = surface }
    advance(node)
  end

  actor.listen_private = deps.listen_private
  return model.receiver(publish, actor)
end

return function(node, deps)
  return node(M, deps)
end
