-- The `model-turn` node: the model of an agent. The lead's lives as long as the
-- session (mag/lead.mag); each worker has its own, with a draft for typed answers.
--
-- What reaches the node is one of its inputs, and each gets an answer. What the graph is
-- to hear goes out on a wire of its own: ToolCalls, Finished, Cancelled or Report. It has
-- nothing to do because of Options, a Steer, a StopTurn or a Cancel, so the answer to
-- those is empty.
--
--   Begin, Left, Messages, Followup    a prompt, in the forms it can have.
--                    It starts a turn. The turn ends with Finished, or with Cancelled if the
--                    graph has a use for that; the lead's host hears of its turns as a Report.
--   Right            what the tools returned for the calls of the turn. (An edge that can
--                    bring one of two things brings MAG's Either: Left is the prompt and
--                    Right the results.)
--   Options          the person chose another model; it is used from the next request on
--   Steer            what the person says during the turn; it goes with the next request
--   StopTurn, Cancel end the turn
--
-- When the model wants tools, the answer to the firing is ToolCalls and the turn stays
-- open. The graph runs the tools and comes back with Right:
--
--   prompt ──> [model-turn] ──ToolCalls──> [run-tool]
--                   ^                          │
--                   └────────── Right ─────────┘
--
-- A prompt that comes during a turn waits for its end. Everything else acts at once.
local answer_types = require("nodes.turn.answer_type")
local compaction = require("nodes.turn.compaction")
local draft = require("nodes.turn.draft")
local firings = require("nodes.turn.firing")
local messages = require("nodes.turn.messages")
local nodes = require("nodes.node")
local tools = require("nodes.turn.tools")
local tool_replies = require("nodes.turn.tool_replies")
local turns = require("nodes.turn.phases")

local M = { name = "mag-model-turn", kinds = { ["mag.model_turn"] = true, ["mag.schema_result"] = true } }

-- What the model is told when it calls both in one response.
local SUBMIT_OR_COMPACT = "submit_output and self_compact can't be in the same response, so none of its calls was made. "
  .. "If your draft is finished, call submit_output alone. "
  .. "Otherwise call self_compact now, and submit_output in a later response."

local PROMPTS = { Begin = true, Left = true, Messages = true, Followup = true }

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
  local spec = { name = M.name, kinds = M.kinds, read_calls = read_calls, compaction = compaction.new(publish) }
  local answer_type = answer_types.new(publish)

  -- === Answers ===

  local function answer(firing, output, value)
    publish(nodes.done(firing, "nefor.llm." .. output, value))
  end

  local function answer_nothing(firing) publish(nodes.answered(firing, {})) end

  -- The end of a turn: its result, or why it was cancelled.
  local function report(firing, occurrence, result, cancelled)
    local value = cancelled and { reason = cancelled } or result
    if occurrence then
      answer(firing, "Report", { occurrence, { constructor = cancelled and "Cancelled" or "Settled", value = value } })
    elseif cancelled and firing.params.cancelled then
      answer(firing, "Cancelled", value)
    else
      answer(firing, "Finished", result or turns.failure(cancelled))
    end
  end

  -- === Asking ===

  local function start_next(node)
    while not node.turn and #node.queue > 0 do
      local waiting = table.remove(node.queue, 1)
      local firing, settings = waiting.firing, waiting.settings
      if waiting.cancelled then
        report(firing, settings.occurrence, nil, waiting.cancelled)
      else
        -- The lead's host sends the person's choice with every prompt. Any other node
        -- keeps its model until Options changes it.
        if firing.input.constructor == "Begin" or not node.selection then node.selection = settings.selection end
        -- What nudges bring is still about the same assignment.
        if firing.input.constructor ~= "Followup" then node.draft, node.last_output = nil, nil end
        turns.open(node, firing, node.selection, settings)
        turns.ask(node, firing, node.selection, messages.of(firing, model_context))
      end
    end
  end

  -- Ask again in the same turn, with what the person said in the meantime.
  local function ask_again(node, firing, said)
    for _, message in ipairs(node.turn.steer or {}) do said[#said + 1] = message end
    node.turn.steer = nil
    turns.ask(node, firing, node.selection, said)
  end

  local function prompt(node, firing)
    local start = firing.input.constructor == "Begin" and firing.input.value or {}
    local occurrence = firing.params.live_report and start.occurrence or nil
    local function reject(reason) report(firing, occurrence, turns.failure(reason)) end
    local settings, err = firings.settings(firing)
    if not settings then return reject(err) end
    if node.turns == 0 then
      local bound, taken = node.bind(settings.conversation_id)
      if not bound then return reject(taken) end
      node.is_session = settings.is_session
    end
    settings.offer, err = tools.offer(firing.params.tools, registered, settings.compaction_policy.kind == "Thresholds", firing.params.schema)
    if not settings.offer then return reject(err) end
    settings.turn_id, settings.occurrence = start.turn_id, occurrence
    node.queue[#node.queue + 1] = { firing = firing, settings = settings }
    start_next(node)
  end

  -- A typed answer needs the type for the model, and a draft.
  function spec.prepare(node, ready)
    local turn = node.turn
    answer_type.ask(node, nil, function(schema)
      tools.add_result_tools(turn.offer, schema)
      node.draft = node.draft or draft.new(function(text, done) answer_type.ask(node, text, done) end)
      turn.draft = node.draft
      ready(node)
    end)
  end

  -- The model has stopped without handing in its draft.
  function spec.remind(node, turn)
    turn.recorder:retry("output_submission_required")
    ask_again(node, turn.firing, { { role = "system", visibility = "diagnostic", content = draft.reminder } })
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

  -- Handing in the answer ends the turn, and a compaction goes on with it.
  local function submits_and_compacts(calls)
    local called = {}
    for _, call in ipairs(calls) do called[call.name] = true end
    return called.submit_output and called.self_compact
  end

  local function refuse_submit_and_compact(node, turn)
    local replies = {}
    for i, call in ipairs(turn.calls) do
      replies[i] = { role = "tool", name = call.name, tool_call_id = call.id,
        content = "[tool error] " .. SUBMIT_OR_COMPACT, error = SUBMIT_OR_COMPACT }
    end
    turn.recorder:retry("compaction_terminal_conflict")
    ask_again(node, turn.firing, replies)
  end

  -- The draft was handed in and has the type. `receipt` is the reply to that call.
  local function take_answer(turn, receipt, result)
    turn.recorder:message({ role = "tool", name = receipt.name, tool_call_id = receipt.id,
      content = nefor.json.encode(receipt.output) })
    turn.calls, turn.phase, turn.result = nil, "answer", result
  end

  -- `calls` are all of the round. The draft has answered some of them: `draft_replies`, by
  -- the place of the call. `others` go to the graph, even when there are none, because a
  -- nudge may wait for the results there.
  local function hand_to_graph(node, turn, calls, others, draft_replies)
    turn.phase, turn.calls = "feedback", others
    turn.ordered, turn.draft_replies = calls, draft_replies
    answer(turn.firing, "ToolCalls", tools.batch(node, turn))
  end

  function spec.calls(node, turn)
    turn.invalid_answers = 0
    if turn.draft and submits_and_compacts(turn.calls) then return refuse_submit_and_compact(node, turn) end
    -- A call to compact the conversation is done here, after the others (spec.after_siblings).
    local calls = spec.compaction.split(node, turn.calls)
    turn.compacts = #calls < #turn.calls
    if not turn.draft then return hand_to_graph(node, turn, calls, calls, {}) end
    turn.draft(calls, function(others, draft_replies, result)
      if result then return take_answer(turn, draft_replies[1], result) end
      hand_to_graph(node, turn, calls, others, draft_replies)
    end)
  end

  function spec.after_siblings(node, turn)
    turn.phase = "self"
    spec.compaction.self_compact(node, function()
      ask_again(node, turn.firing, turn.held_nudges)
      turn.held_nudges = nil
    end, function(err) turns.fail(node, err) end)
  end

  -- === Stopping ===

  local function stop_now(node, reason)
    local turn = node.turn
    turns.stop(node, reason)
    -- The lead's host can go on at once. The next prompt still waits until the end of
    -- the turn is in the conversation.
    if turn.occurrence and not turn.compaction_ends then
      turn.reported = true
      report(turn.firing, turn.occurrence, nil, reason)
    end
  end

  -- Stop the turn, or only the one with this id if it is given; it may still wait.
  -- While the tools run, the graph is told to stop them and brings back what they
  -- have done, so that isn't lost.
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
    if turn.run_error then return publish(nodes.failed(turn.firing, turn.run_error)) end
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

  function on.Cancel(node, firing, reason)
    stop(node, reason)
    answer_nothing(firing)
  end

  function on.Steer(node, firing, which)
    if node.turn and node.turn.turn_id == which.turn_id then steer(node.turn, messages.of(firing, model_context)) end
    answer_nothing(firing)
  end

  function on.Options(node, firing, selection)
    if selection.provider == "" or selection.model == "" then
      local field = selection.model == "" and "model" or "provider"
      return answer(firing, "Finished", turns.failure(field .. " must be a non-empty string"))
    end
    node.selection = selection
    -- A prompt that waits was sent with the older choice.
    for _, waiting in ipairs(node.queue) do waiting.settings.selection = selection end
    answer_nothing(firing)
  end

  function on.Right(node, firing, round)
    local turn, handle = node.turn, round.feedback
    if not turn or turn.phase ~= "feedback" then
      node.replies.take(handle, node.id)
      tool_replies.report_unused(publish, node.run_id, handle, "feedback_without_waiting_turn")
      -- The lead's host has heard how that turn ended.
      if firing.params.live_report then return answer_nothing(firing) end
      return answer(firing, "Finished", turns.failure("no outstanding tool batch"))
    end
    turn.firing = firing
    local results, err = node.replies.take(handle, node.id)
    if results and #results ~= #turn.calls then
      err = ("Tool result batch has %s results than pending calls"):format(#results > #turn.calls and "more" or "fewer")
    end
    local told
    if not err then
      local replies = messages.in_call_order(turn.ordered, turn.draft_replies, results)
      told, err = messages.of_results(turn.ordered, replies, round.following, model_context)
    end
    turn.ordered, turn.draft_replies = nil, nil
    if err then
      -- The graph is wired wrong. That fails the run, and nothing of these results
      -- belongs in the conversation.
      tool_replies.report_unused(publish, node.run_id, handle, "feedback_rejected")
      turn.calls = nil
      return turns.fail_run(node, err)
    end
    local stopped = turn.stopping
    for _, result in ipairs(handle.results) do
      if result.settlement.constructor == "Interrupted" then stopped = stopped or result.settlement.value end
    end
    if not (stopped or turn.compacts) then return ask_again(node, firing, told) end
    -- The results are written now, and there is no next request, or not before the
    -- compaction. What the nudges say waits for it.
    turn.held_nudges = {}
    for _, message in ipairs(told) do
      if message.role == "tool" then turn.recorder:message(message)
      else turn.held_nudges[#turn.held_nudges + 1] = message end
    end
    turn.calls = nil
    if stopped then return stop_now(node, stopped) end
    turn.phase = "siblings"
    if not next(turn.pending) then spec.after_siblings(node, turn) end
  end

  function spec.fire(node, firing)
    local constructor = firing.input.constructor
    if PROMPTS[constructor] then return prompt(node, firing) end
    on[constructor](node, firing, firing.input.value)
  end

  local receive = turns.receiver(publish, spec)
  return function(body)
    if body.kind == "mag.schema_result" then return answer_type.receive(body) end
    receive(body)
  end
end

return M
