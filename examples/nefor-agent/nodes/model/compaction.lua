-- Keeps an agent's conversation within what its model can read.
--
-- A conversation is compacted when the provider has replaced the older part of it
-- with something shorter, a checkpoint. When that happens is the run's compaction
-- policy (`compaction_policy` in config/settings.lua for the example's agents):
--
--   Disabled     never by itself
--   Thresholds   at soft_percent of the context the model is told how full it is, and
--                again every step_percent; it can then call `self_compact`. At
--                hard_percent the conversation is compacted before the next request.
--
-- Before every request:
--
--   what can the model read? ─> how full is it? ─┬─> fine ─────────────> ask
--                                                ├─> tell the model ───> ask
--                                                └─> compact ─> again: how full?
--
-- A notice counts as read when the provider says that a request had it in its context
-- (bind) and the model has answered (acknowledge). Only then is `self_compact` allowed.
--
-- Everything asked here has one answer, found by the id of what was asked. The
-- conversation itself, with its notices and checkpoints, is conversation-manager's.
local conversation = require("nefor.conversation_protocol")
local policy = require("nefor.compaction_policy")
local provider = require("nefor.provider_protocol")
local usage = require("nefor.context_usage")
local M = {}

local function reason(err)
  if type(err) == "table" then err = err.code or err.message end
  return err or "compaction_failed"
end

-- === What answers what was asked ===

-- By the kind of what was asked: the value of an answer, nil and why not, or nothing
-- when the message isn't the answer yet.
local answer_to = {}

answer_to[conversation.compaction_prepare_request.kind] = function(body)
  if body.kind ~= conversation.compaction_prepared.kind then return end
  if body.outcome.kind == "Ready" then return body.outcome end
  return nil, reason(body.outcome.error)
end

answer_to[conversation.context_request.kind] = function(body)
  if body.kind == conversation.query_rejected.kind then return nil, reason(body) end
  if body.kind ~= conversation.context_snapshot.kind then return end
  -- The person started a compaction of their own.
  if body.context.pending_compaction then return nil, "compaction_recovery_required" end
  return body.context
end

answer_to[conversation.context_compact_request.kind] = function(body, asked)
  if body.kind == conversation.context_compact_accepted.kind then asked.accepted = true end
  -- After it was accepted, a rejection is about cancelling it.
  if body.kind == conversation.context_compact_rejected.kind and not asked.accepted then return nil, reason(body) end
  if body.kind ~= conversation.fact_recorded.kind then return end
  if body.event.kind == "context_compaction_failed" then return nil, reason(body.event.error) end
  if body.event.kind == "context_compaction_completed" then
    return { status = "compacted", request_id = body.event.request_id, epoch_id = body.event.request_id,
      sequence = body.event.sequence }
  end
end

local function notice_answer(body)
  if body.kind == conversation.context_notice_rejected.kind then return nil, reason(body) end
  if body.kind == conversation.context_notice_accepted.kind then return body.receipt end
end
answer_to[conversation.context_notice_append.kind] = notice_answer
answer_to[conversation.context_notice_bind.kind] = notice_answer
answer_to[conversation.context_notice_acknowledge.kind] = notice_answer

local NOTICE = "Context usage is %g%% of the regular %g-token window (%g tokens). You may now request self_compact({}) to compact this context. Automatic compaction runs before another model request at %g%%."

-- Give the model's own `self_compact` calls their result: what became of the
-- compaction, or why there was none.
local function answer_self_calls(round, compacted, err)
  local own = round.self_calls
  if not own then return end
  round.self_calls = nil
  for _, call in ipairs(own) do
    local problem = next(call.args) and "invalid_arguments" or err
    round.turn.recorder:message({ role = "tool", name = call.name, tool_call_id = call.id, error = problem,
      content = problem and ("[tool error] " .. problem) or nefor.json.encode(compacted) }, nil, "continuation")
  end
end

function M.new(publish)
  local rounds = {} -- one request and its answer, by conversation, while this file has a part in it
  local waiting = {} -- what was asked and not answered, by its id
  local count = 0

  -- Ask something. `done` gets the answer; a refusal ends the round (round.fail).
  local function ask(round, message, done)
    count = count + 1
    -- The count starts again when a session is reopened, and its conversation goes on.
    local id = ("%s:%s:compaction:%d"):format(round.id, round.run_id, count)
    message[answer_to[message.kind] == notice_answer and "command_id" or "request_id"] = id
    round.asked = id
    waiting[id] = { round = round, kind = message.kind, done = done }
    publish(message)
  end

  -- The conversation as the model reads it, at `watermark` or later.
  local function read(round, watermark, done)
    ask(round, conversation.context_request { conversation_id = round.id, view = "model",
      min_watermark = watermark, provider = round.provider, model = round.model }, done)
  end

  -- `call_id` is the model's own call, if it asked. Then its answer with the calls stays
  -- in the conversation after the checkpoint.
  local function compact(round, view, call_id, done)
    ask(round, conversation.context_compact_request {
      conversation_id = round.id, turn_id = round.turn.turn_id, epoch_id = view.policy_state.epoch_id,
      history_id = view.history_id, context_watermark = view.watermark,
      history_cutoff = call_id and round.history_length or view.history_length,
      provider = round.provider, model = round.model, provider_options = round.options,
      trigger = call_id and "self" or "hard", tool_call_id = call_id,
    }, function(compacted)
      round.compacted = compacted
      read(round, compacted.sequence, function(shorter)
        round.compacted = nil
        round.turn.watermark = shorter.watermark
        done(shorter, compacted)
      end)
    end)
  end

  -- === Before a request ===

  -- Make room, or tell the model, and then `send` the request. `fail` gets why not.
  local function before(node, turn, send, fail)
    local selection = turn.selection
    local round = { id = node.id, run_id = node.run_id, turn = turn,
      provider = selection.provider, model = selection.model, options = selection.provider_options }
    rounds[node.id] = round
    function round.fail(err)
      rounds[node.id] = nil
      fail(err)
    end

    local function send_with(view)
      local notice = view.policy_state.outstanding_notice
      round.history_length = view.history_length
      round.notice = notice
      turn.watermark = view.watermark
      turn.notice_id, turn.epoch_id = notice and notice.notice_id, notice and notice.epoch_id
      send()
      round.request = turn.request
    end

    local function tell_the_model(view, data)
      local text = NOTICE:format(data.measured_percent, data.regular_window, data.total_tokens,
        turn.compaction_policy.hard_percent)
      ask(round, conversation.context_notice_append { conversation_id = node.id, turn_id = turn.turn_id,
        expected_watermark = view.watermark, epoch_id = view.policy_state.epoch_id, history_id = view.history_id,
        provider = round.provider, model = round.model, notice_data = data, text = text },
        function(receipt) read(round, receipt.watermark, send_with) end)
    end

    local function check(view, compacted)
      local decision, err = policy.preflight(turn.compaction_policy, view.policy_state,
        view.latest_response_usage, round.ready.regular_window)
      if not decision then return round.fail(err) end
      if decision.kind == "Allow" then return send_with(view) end
      if decision.kind == "Notice" then return tell_the_model(view, decision.notice_data) end
      -- It is as full as before. Another compaction wouldn't help either.
      if compacted then return round.fail("compaction_no_progress") end
      compact(round, view, nil, check)
    end

    local compacted = turn.just_compacted
    turn.just_compacted = nil
    ask(round, conversation.compaction_prepare_request { provider = round.provider, model = round.model,
      provider_options = round.options, policy = policy.raw(turn.compaction_policy) }, function(ready)
        round.ready = ready
        read(round, turn.watermark, function(view) check(view, compacted) end)
      end)
  end

  -- === While the provider answers ===

  -- The model has read the notice when the request had it and an answer came. A later
  -- answer to the same request can still fail, so this doesn't wait for the end.
  local function acknowledge(round)
    if not round.bound or not round.answered or round.acknowledging then return end
    round.acknowledging = true
    ask(round, conversation.context_notice_acknowledge(round.inclusion), function()
      round.delivered = true
      if round.when_delivered then round.when_delivered() end
    end)
  end

  local function had_in_context(round, body)
    if round.inclusion or not round.notice or body.notice_id ~= round.notice.notice_id then return end
    round.inclusion = { conversation_id = round.id, turn_id = round.turn.turn_id, request_id = body.request_id,
      notice_id = round.notice.notice_id, epoch_id = round.notice.epoch_id,
      context_watermark = body.context_watermark, history_id = body.history_id,
      provider = round.provider, model = round.model }
    ask(round, conversation.context_notice_bind(round.inclusion), function()
      round.bound = true
      acknowledge(round)
    end)
  end

  local function provider_said(round, body)
    if body.kind == provider.context_included.kind then return had_in_context(round, body) end
    if body.event == "usage" then
      round.measurement = usage.measurement(body.latest_response_usage) or round.measurement
    end
    if round.inclusion and (body.event == "response_completed" or round.measurement) then
      round.answered = true
      acknowledge(round)
    end
  end

  -- The answer is complete. `done` gets how full the context was with it.
  local function success(node, body, done)
    local round, result = rounds[node.id], body.result or body
    round.request = nil
    -- The manager records what the provider measured itself. What is only in the result,
    -- or has to be worked out from it, is recorded here.
    local recorded = usage.measurement(body.latest_response_usage) or round.measurement
    local measurement = recorded or usage.measurement(result.latest_response_usage)
    if not measurement and not result.billing_components and not body.billing_components then
      measurement = usage.from_response(result.usage or body.usage)
    end
    local function finish()
      rounds[node.id] = nil
      if measurement and not recorded then
        round.turn.recorder:response_usage(body.request_id, round.provider, round.model, measurement)
      end
      node.last_round = round
      done(measurement)
    end
    if not round.notice or round.delivered then return finish() end
    if not round.inclusion then return round.fail("notice_inclusion_missing") end
    round.answered, round.when_delivered = true, finish
    acknowledge(round)
  end

  -- === When the model compacts its own conversation ===

  -- The calls of an answer without the model's own `self_compact` calls. Those wait
  -- until the others have their results.
  local function split(node, calls)
    local round = node.last_round
    local others, own = {}, {}
    for _, call in ipairs(calls) do
      local list = call.name == "self_compact" and own or others
      list[#list + 1] = call
    end
    if #own > 0 then
      round.self_calls = own
      rounds[node.id] = round
    end
    return others
  end

  -- Compact, and give the calls their results. This is still the round of the answer
  -- with the calls: its model, even if the person has chosen another one since.
  local function self_compact(node, done, fail)
    local round = rounds[node.id]
    if not round then return done() end
    local first
    for _, call in ipairs(round.self_calls) do
      if not next(call.args) then first = first or call.id end
    end
    local function finish(_, compacted, err)
      rounds[node.id] = nil
      answer_self_calls(round, compacted, err)
      round.turn.just_compacted = compacted
      done()
    end
    function round.fail(err)
      rounds[node.id] = nil
      answer_self_calls(round, nil, err)
      fail(err)
    end
    if not first then return finish() end
    read(round, round.turn.watermark, function(view)
      local allowed, err = policy.self_eligibility(round.turn.compaction_policy, view.policy_state, {
        kind = round.ready.capability.kind, provider = round.provider, model = round.model, history_id = view.history_id })
      if not allowed then return finish(nil, nil, err) end
      compact(round, view, first, finish)
    end)
  end

  -- === When the turn stops ===

  -- Give up what is going on, then `close` the turn. A checkpoint that is already being
  -- made can still be finished, so its end is waited for.
  local function cancel(node, close)
    local round = rounds[node.id]
    if not round then return close() end
    local function finish(compacted, err)
      rounds[node.id] = nil
      -- With results that aren't the calls', no call gets one (model_turn.lua).
      if not round.turn.firing_error then answer_self_calls(round, compacted, err) end
      close()
    end
    if round.turn.firing_error then return finish() end
    if round.answered and not round.delivered then
      -- The model has read the notice. That should be known before the turn ends.
      round.when_delivered = function() finish(nil, "compaction_interrupted") end
      round.fail = function(err) finish(nil, err) end
      return
    end
    local asked = waiting[round.asked]
    if asked and asked.kind == conversation.context_compact_request.kind then
      if asked.cancelled then return end
      asked.cancelled = finish
      publish(conversation.context_compact_cancel { conversation_id = round.id, request_id = round.asked,
        reason = "compaction_interrupted" })
      return
    end
    if asked then waiting[round.asked] = nil end
    if round.compacted then return finish(round.compacted) end
    finish(nil, "compaction_interrupted")
  end

  -- === Messages ===

  local function receive(body)
    local round = rounds[body.conversation_id]
    if round and round.request and round.request == body.request_id
        and (body.kind == provider.context_included.kind or body.kind == provider.event.kind) then
      provider_said(round, body)
    end
    local id = body.kind == conversation.fact_recorded.kind and body.event.request_id
      or body.command_id or body.request_id
    local asked = waiting[id]
    if not asked then return end
    local value, err = answer_to[asked.kind](body, asked)
    if not value and not err then return end
    waiting[id] = nil
    if asked.round.asked == id then asked.round.asked = nil end
    if asked.cancelled then asked.cancelled(value, err)
    elseif err then asked.round.fail(err)
    else asked.done(value) end
  end

  return { before = before, success = success, split = split, self_compact = self_compact, cancel = cancel,
    receive = receive }
end

return M
