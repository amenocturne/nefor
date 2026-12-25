-- The `model-turn` node: the model of the lead, for as long as the session lasts
-- (mag/lead.mag). The agents of workflows are made of smaller nodes (init.lua).
--
-- What reaches the node is one of its inputs, and each gets an answer. What the graph is
-- to hear goes out on a wire of its own: ToolCalls or Report. It has nothing to do because
-- of a Steer or a StopTurn, so the answer to those is empty.
--
--   Begin     a prompt of the person. It starts a turn, and the turn ends with a Report for
--             the lead's host (lua/libs/agentic-loop)
--   Results   what the tools returned for the calls of the turn
--   Steer     what the person says during the turn; it goes with the next request
--   StopTurn  ends the turn
--
-- When the model wants tools, the answer to the firing is ToolCalls and the turn stays
-- open. The graph runs the tools and comes back with their results:
--
--   prompt ──> [model-turn] ──ToolCalls──> [run-tool]
--                   ^                          │
--                   └───────── Results ────────┘
--
-- A prompt that comes during a turn waits for its end. Everything else acts at once.
local compaction = require("nodes.turn.compaction")
local firings = require("nodes.turn.firing")
local messages = require("nodes.turn.messages")
local node_module = require("nodes.node")
local tools = require("nodes.turn.tools")
local tool_replies = require("nodes.turn.tool_replies")
local turns = require("nodes.turn.phases")

local M = { name = "mag-model-turn", kinds = { ["mag.model_turn"] = true } }

-- The calls of an answer, or why it can't be used. Providers name the fields of a
-- call in two ways. Arguments that aren't JSON are the model's mistake, and it can
-- correct them.
local function read_calls(turn, result)
  local raw = result.tool_calls
  if not raw or #raw == 0 then raw = turn.streamed_calls end
  if #raw == 0 then
    if result.finish_reason == "tool_calls" then return nil, "expected completed external tool calls" end
    return nil
  end
  local calls, seen = nefor.json.mark_array({}), {}
  for i, call in ipairs(raw) do
    if not call.id or call.id == "" or seen[call.id] then
      return nil, "invalid or duplicate provider tool call at index " .. i
    end
    seen[call.id] = true
    local called = call["function"] or call
    if #turn.offer.names == 0 then return nil, "unexpected external tool: " .. called.name end
    local args = called.args
    if args == nil then args = called.arguments end
    if type(args) == "string" then
      local decoded, problem = nefor.json.decode(args)
      if decoded == nil then return nil, ("invalid JSON arguments for %s (%s)"):format(called.name, problem), true end
      args = decoded
    end
    if type(args) ~= "table" or nefor.json.is_array(args) then
      return nil, "expected object arguments for " .. called.name, true
    end
    calls[i] = { id = call.id, name = called.name, args = args }
  end
  return calls
end

-- `registered` holds the names of the tools there are (tools.lua), `model_context` says how
-- much a model reads (libs/model-context.lua), and `max_invalid_answers` is the limit
-- `invalid_answers` of config/settings.lua.
function M.new(publish, registered, model_context, max_invalid_answers)
  local nodes = node_module.new(publish)
  local spec = { name = M.name, kinds = M.kinds, read_calls = read_calls, compaction = compaction.new(publish) }

  -- === Answers ===

  local function answer(firing, output, value)
    nodes.done(firing, "nefor.model." .. output, value)
  end

  local function answer_nothing(firing) nodes.answer(firing, {}) end

  -- The end of a turn: its result, or why it was cancelled.
  local function report(firing, occurrence, result, cancelled)
    answer(firing, "Report", { occurrence, cancelled
      and { constructor = "Cancelled", value = { reason = cancelled } }
      or { constructor = "Settled", value = result } })
  end

  -- === Asking ===

  local function start_next(node)
    while not node.turn and #node.queue > 0 do
      local waiting = table.remove(node.queue, 1)
      local firing, settings = waiting.firing, waiting.settings
      if waiting.cancelled then
        report(firing, settings.occurrence, nil, waiting.cancelled)
      else
        -- The host sends the person's choice of a model with every prompt.
        node.selection = settings.selection
        turns.open(node, firing, node.selection, settings)
        turns.ask(node, firing, node.selection, messages.of_person(firing.input.value.messages))
      end
    end
  end

  -- Ask again in the same turn, with what the person said in the meantime.
  local function ask_again(node, firing, said)
    for _, message in ipairs(node.turn.steer or {}) do said[#said + 1] = message end
    node.turn.steer = nil
    turns.ask(node, firing, node.selection, said)
  end

  local function prompt(node, firing, start)
    local function reject(reason) report(firing, start.occurrence, turns.failure(reason)) end
    local settings, err = firings.settings(firing)
    if not settings then return reject(err) end
    settings.offer, err = tools.offer(firing.params.tools, registered, settings.compaction_policy.kind == "Thresholds")
    if not settings.offer then return reject(err) end
    settings.turn_id, settings.occurrence = start.turn_id, start.occurrence
    node.queue[#node.queue + 1] = { firing = firing, settings = settings }
    start_next(node)
  end

  -- The model wrote arguments that aren't JSON. None of its calls was made. It may try
  -- again, but not for ever.
  function spec.correct(node, turn, err)
    turn.invalid_answers = turn.invalid_answers + 1
    if turn.message then turn.recorder:interrupt_message(turn.message, { reason = err }, "diagnostic") end
    turn.message = nil
    if turn.invalid_answers >= max_invalid_answers then
      return turns.fail(node, ("The model's tool calls had invalid arguments %d times in a row, so the turn has ended. The last time: %s")
        :format(turn.invalid_answers, err))
    end
    turn.recorder:retry("invalid_tool_call_arguments")
    ask_again(node, turn.firing, { { role = "system", visibility = "diagnostic",
      content = err .. ". No calls were executed. Retry the batch with valid JSON object arguments." } })
  end

  -- === Tool calls ===

  function spec.calls(node, turn)
    turn.invalid_answers = 0
    -- A call to compact the conversation is done here, after the others (spec.after_siblings).
    local calls = spec.compaction.split(node, turn.calls)
    turn.compacts = #calls < #turn.calls
    turn.phase, turn.calls = "feedback", calls
    answer(turn.firing, "ToolCalls", tools.batch(node, turn))
  end

  function spec.after_siblings(node, turn)
    turn.phase = "self"
    spec.compaction.self_compact(node, function()
      ask_again(node, turn.firing, {})
    end, function(err) turns.fail(node, err) end)
  end

  -- === Stopping ===

  local function stop_now(node, reason)
    local turn = node.turn
    turns.stop(node, reason)
    -- The lead's host can go on at once. The next prompt still waits until the end of
    -- the turn is in the conversation.
    if not turn.compaction_ends then
      turn.reported = true
      report(turn.firing, turn.occurrence, nil, reason)
    end
  end

  -- Stop the turn, or only the one with this id if it is given; it may still wait. When tools
  -- run, it stops after them, so that what they have done isn't lost.
  local function stop(node, reason, turn_id)
    for _, waiting in ipairs(node.queue) do
      if not turn_id or waiting.settings.turn_id == turn_id then waiting.cancelled = reason end
    end
    local turn = node.turn
    if not turn or (turn_id and turn.turn_id ~= turn_id) or turn.phase == "closing" or turn.stopping then return end
    if turn.phase ~= "feedback" then return stop_now(node, reason) end
    turn.stopping = reason
    publish { kind = "mag.cancel_batch", cancel_group = turn.cancel_group, reason = reason }
  end

  function spec.interrupt(node) stop(node, "interrupt") end

  function spec.retire(node)
    -- The graph can't bring results any more, but the tools may still finish. So
    -- nothing is said about the calls.
    if node.turn then node.turn.calls = nil end
    turns.stop(node, "retired")
  end

  function spec.finished(node, turn)
    if turn.run_error then return nodes.fail(turn.firing, turn.run_error) end
    if not turn.reported then report(turn.firing, turn.occurrence, turn.result, turn.stopped) end
    start_next(node)
  end

  local function steer(turn, said)
    if not turn or turn.phase == "answer" or turn.phase == "closing" or turn.stopping then return end
    turn.steer, turn.delivered = turn.steer or {}, turn.delivered or {}
    for _, message in ipairs(said) do
      local id = message.delivery_id -- the host may send the same one again
      if not id or not turn.delivered[id] then turn.steer[#turn.steer + 1] = message end
      if id then turn.delivered[id] = true end
    end
  end

  -- `mag.signal_node` does the same for any model node of a run.
  function spec.signal(node, name, message)
    if name == "steer" then steer(node.turn, { { role = "user", content = message.text } }) end
  end

  -- === What each input does ===

  local on = {}

  function on.StopTurn(node, firing, which)
    stop(node, which.reason, which.turn_id)
    answer_nothing(firing)
  end

  function on.Steer(node, firing, which)
    if node.turn and node.turn.turn_id == which.turn_id then steer(node.turn, messages.of_person(which.messages)) end
    answer_nothing(firing)
  end

  function on.Results(node, firing, handle)
    local turn = node.turn
    if not turn or turn.phase ~= "feedback" then
      -- The host has heard how that turn ended.
      node.replies.take(handle, node.id)
      tool_replies.report_unused(publish, node.run_id, handle, "feedback_without_waiting_turn")
      return answer_nothing(firing)
    end
    turn.firing = firing
    local results, err = node.replies.take(handle, node.id)
    if results and #results ~= #turn.calls then
      err = ("Tool result batch has %s results than pending calls"):format(#results > #turn.calls and "more" or "fewer")
    end
    local told
    if not err then told, err = messages.of_results(turn.calls, results, model_context) end
    if err then
      -- The graph is wired wrong. That fails the run, and nothing of these results
      -- belongs in the conversation.
      tool_replies.report_unused(publish, node.run_id, handle, "feedback_rejected")
      turn.calls = nil
      return turns.fail_run(node, err)
    end
    if not (turn.stopping or turn.compacts) then return ask_again(node, firing, told) end
    -- The results are written now, and there is no next request, or not before the
    -- compaction.
    for _, message in ipairs(told) do turn.recorder:message(message) end
    turn.calls = nil
    if turn.stopping then return stop_now(node, turn.stopping) end
    turn.phase = "siblings"
    if not next(turn.pending) then spec.after_siblings(node, turn) end
  end

  on.Begin = prompt

  function spec.fire(node, firing) on[firing.input.constructor](node, firing, firing.input.value) end

  return turns.receiver(publish, nodes, spec)
end

return M
