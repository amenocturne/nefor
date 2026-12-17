-- Compaction for one stock actor. The manager owns history, including notice
-- delivery and checkpoints. Only its recorded terminal fact commits a request.
--
--   input receipts -> prepare -> read -> notice or checkpoint -> read -> invoke
--   inclusion -> bind + successful response -> acknowledge -> assistant facts
--   sibling receipts -> read -> self checkpoint -> read -> self results
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local policy = require("nefor.compaction_policy")
local usage = require("nefor.context_usage")
local json = require("nefor.json_copy")
local M = {}

local notice_operations = {
  [conversation.context_notice_append.kind] = "context_notice_appended",
  [conversation.context_notice_bind.kind] = "context_notice_included",
  [conversation.context_notice_acknowledge.kind] = "context_notice_delivered",
}

local function reason(err)
  if type(err) == "table" then return err.code or err.message or "compaction_failed" end
  return err or "compaction_failed"
end

local function same_path(a, b)
  if type(a) ~= "table" or type(b) ~= "table" or #a ~= #b then return false end
  for i, part in ipairs(a) do if b[i] ~= part then return false end end
  return true
end

-- A command has exactly one continuation. Admission and provider artifact
-- publication are deliberately absent from the list of replies.
local function reply(command, body)
  local kind = body.kind
  if body.conversation_id and body.conversation_id ~= command.conversation_id then return end
  if command.kind == conversation.compaction_prepare_request.kind then
    if kind ~= conversation.compaction_prepared.kind or body.provider ~= command.provider then return end
    local outcome = body.outcome
    if outcome.kind == "Ready" then return outcome end
    return nil, reason(outcome.error)
  elseif command.kind == conversation.context_request.kind then
    if kind == conversation.query_rejected.kind then return nil, reason(body) end
    if kind ~= conversation.context_snapshot.kind or body.conversation_id ~= command.conversation_id then return end
    local view = body.context
    if not body.found or type(view) ~= "table" then return nil, "conversation_not_found" end
    if type(view.watermark) ~= "number" or view.watermark < command.min_watermark then
      return nil, "conversation_watermark_stale"
    end
    if view.pending_compaction then return nil, "compaction_recovery_required" end
    return view
  elseif command.kind == conversation.context_compact_request.kind then
    if kind == conversation.context_compact_rejected.kind then return nil, reason(body) end
    if kind ~= conversation.fact_recorded.kind then return end
    local event = body.event
    if event.conversation_id ~= command.conversation_id or event.epoch_id ~= command.epoch_id
        or event.provider ~= command.provider or event.model ~= command.model
        or not same_path(event.history_id, command.history_id) then return end
    if event.kind == "context_compaction_failed" then return nil, reason(event.error) end
    if event.kind == "context_compaction_completed" then
      return { status = "compacted", request_id = event.request_id,
        epoch_id = event.request_id, sequence = event.sequence }
    end
  elseif body.command_id == command.command_id and body.request_id == command.request_id then
    if kind == conversation.context_notice_rejected.kind then return nil, reason(body) end
    local receipt = body.receipt
    if kind == conversation.context_notice_accepted.kind and body.operation == notice_operations[command.kind]
        and body.conversation_id == command.conversation_id and receipt and receipt.kind == "Accepted"
        and receipt.epoch_id == command.epoch_id and (not command.notice_id or receipt.notice_id == command.notice_id)
        and type(receipt.watermark) == "number" then return receipt end
  end
end

local function settle(round, receipt, failure)
  local batch = round.batch
  if not batch then return end
  round.batch = nil
  for _, call in ipairs(batch.calls) do
    local err = batch.errors[call.id] or failure
    round.turn.recorder:message({ role = "tool", name = call.name, tool_call_id = call.id,
      content = err and ("[tool error] " .. err) or nefor.json.encode(receipt), error = err }, nil, "continuation")
  end
end

function M.new(publish, _deps)
  local pending, active, serial = {}, {}, 0
  local function ask(round, command, done)
    serial = serial + 1
    -- The serial restarts with each process while the conversation persists.
    local id = round.id .. ":" .. round.run_id .. ":compaction:" .. serial
    if notice_operations[command.kind] then command.command_id = id else command.request_id = id end
    round.wait = id
    pending[id] = { round = round, command = command, done = done }
    publish(command)
  end

  local function read(round, minimum, done)
    ask(round, conversation.context_request { conversation_id = round.id, view = "model",
      min_watermark = minimum, provider = round.provider, model = round.model }, done)
  end

  local function compact(round, view, call_id, done)
    ask(round, conversation.context_compact_request {
      conversation_id = round.id, turn_id = round.turn_id, epoch_id = view.policy_state.epoch_id,
      history_id = view.history_id, context_watermark = view.watermark,
      history_cutoff = call_id and round.cutoff or view.history_length,
      provider = round.provider, model = round.model, provider_options = round.options,
      trigger = call_id and "self" or "hard", tool_call_id = call_id,
    }, function(receipt)
      round.checkpoint = receipt
      read(round, receipt.sequence, function(committed)
        round.checkpoint = nil
        if committed.policy_state.epoch_id ~= receipt.request_id then
          return round.fail("compaction_commit_not_visible")
        end
        round.turn.watermark = committed.watermark
        done(committed, receipt)
      end)
    end)
  end

  local function before(node, turn, invoke, fail)
    if type(turn.watermark) ~= "number" then return fail("missing input watermark") end
    local selection = turn.selection
    local round = { id = node.id, run_id = node.run_id, turn_id = turn.turn_id, turn = turn, policy = turn.compaction_policy,
      provider = selection.provider, model = selection.model, options = selection.provider_options }
    active[node.id] = round
    round.fail = function(err)
      active[node.id] = nil
      settle(round, nil, err)
      fail(err)
    end
    local function submit(view)
      local notice = view.policy_state.outstanding_notice
      round.cutoff = view.history_length
      round.notice = notice
      turn.watermark = view.watermark
      turn.notice_id, turn.epoch_id = notice and notice.notice_id, notice and notice.epoch_id
      invoke(node, turn)
      round.request = turn.request
    end
    local function check(view, after_commit)
      local decision, err = policy.preflight(round.policy, view.policy_state,
        view.latest_response_usage, round.ready.regular_window)
      if not decision then return round.fail(err) end
      if decision.kind == "Compact" then
        if after_commit then return round.fail("compaction_no_progress") end
        return compact(round, view, nil, check)
      end
      if decision.kind == "Allow" then return submit(view) end
      local data = decision.notice_data
      local text = string.format("Context usage is %g%% of the regular %g-token window (%g tokens). You may now request self_compact({}) to compact this context. Automatic compaction runs before another model request at %g%%.",
        data.measured_percent, data.regular_window, data.total_tokens, round.policy.hard_percent)
      ask(round, conversation.context_notice_append { conversation_id = node.id, turn_id = round.turn_id,
        expected_watermark = view.watermark, epoch_id = view.policy_state.epoch_id,
        history_id = view.history_id, provider = round.provider, model = round.model,
        notice_data = data, text = text }, function(receipt)
          read(round, receipt.watermark, function(fresh)
            local notice = fresh.policy_state.outstanding_notice
            if not notice or notice.notice_id ~= receipt.notice_id then return round.fail("notice_not_visible") end
            submit(fresh)
          end)
        end)
    end
    local committed = turn.compaction_commit
    turn.compaction_commit = nil
    ask(round, conversation.compaction_prepare_request { provider = round.provider, model = round.model,
      provider_options = round.options, policy = policy.raw(round.policy) }, function(ready)
        round.ready = ready
        read(round, turn.watermark, function(view) check(view, committed) end)
      end)
  end

  -- A native response can consume the notice even if a later response in
  -- the same invocation fails. Bind and acknowledge once before closing.
  local function deliver(round)
    if not round.bound or not round.completed or round.acknowledging then return end
    round.acknowledging = true
    ask(round, conversation.context_notice_acknowledge(round.inclusion), function()
      round.delivered = true
      if round.resume then round.resume() end
    end)
  end

  local function included(round, body)
    local notice = round.notice
    if not notice or round.inclusion or body.notice_id ~= notice.notice_id or body.epoch_id ~= notice.epoch_id
        or body.model ~= round.model or body.context_watermark ~= round.turn.watermark
        or not same_path(body.history_id, notice.history_id) then return end
    round.inclusion = { conversation_id = round.id, turn_id = round.turn_id, request_id = body.request_id,
      notice_id = notice.notice_id, epoch_id = notice.epoch_id, context_watermark = body.context_watermark,
      history_id = body.history_id, provider = round.provider, model = round.model }
    ask(round, conversation.context_notice_bind(round.inclusion), function()
      round.bound = true
      deliver(round)
    end)
  end

  local function receive(body)
    local round = active[body.conversation_id]
    if round and round.request and body.request_id == round.request and body.provider == round.provider then
      if body.kind == provider.context_included.kind then included(round, body); return true end
      if body.kind == provider.event.kind and (body.model == nil or body.model == round.model) then
        if body.event == "usage" then
          round.measurement = usage.measurement(body.latest_response_usage) or round.measurement
        end
        if round.inclusion and (body.event == "response_completed" or round.measurement) then
          round.completed = true
          deliver(round)
        end
      end
    end
    local event = body.kind == conversation.fact_recorded.kind and body.event
    local id = event and event.request_id or body.command_id or body.request_id
    local wait = pending[id]
    if not wait then return false end
    if wait.command.kind == conversation.context_compact_request.kind then
      if body.kind == conversation.context_compact_accepted.kind and body.conversation_id == wait.round.id then
        wait.admitted = true
        return true
      end
      -- Once admitted, a rejection can concern the cancel, not the checkpoint.
      if body.kind == conversation.context_compact_rejected.kind and wait.admitted then return false end
    end
    local value, err = reply(wait.command, body)
    if not value and not err then return false end
    pending[id], wait.round.wait = nil, nil
    if wait.cancelled then wait.cancelled(value, err)
    elseif err then wait.round.fail(err) else wait.done(value) end
    return true
  end

  -- A provider can finish while the bind receipt is still on the bus.
  local function success(node, body, done)
    local round = active[node.id]
    if not round or not round.request or body.request_id ~= round.request then return end
    round.request = nil
    local result = body.result or body
    -- The manager records top-level measurements before forwarding the event.
    -- Only nested results and exact response fallbacks need a separate fact.
    local recorded = usage.measurement(body.latest_response_usage) or round.measurement
    local measurement = recorded or usage.measurement(result.latest_response_usage)
    if not measurement and not result.billing_components and not body.billing_components then
      measurement = usage.from_response(result.usage or body.usage)
    end
    local function finish()
      active[node.id] = nil
      if measurement and not recorded then
        round.turn.recorder:response_usage(body.request_id, round.provider, round.model, measurement)
      end
      round.turn.compaction_round = round
      done(measurement)
    end
    if not round.notice then return finish() end
    if not round.inclusion then return round.fail("notice_inclusion_missing") end
    if round.delivered then return finish() end
    round.completed, round.resume = true, finish
    deliver(round)
  end

  -- Record the full assistant batch. Only siblings cross the graph, including
  -- draft edits; a terminal conflict must reject every call before any edit.
  local function split(node, calls)
    local turn = node.turn
    local round = turn.compaction_round
    turn.compaction_round = nil
    local siblings, batch, terminal = {}, { calls = {}, errors = {} }, false
    for _, call in ipairs(calls) do
      if call.name == "self_compact" then
        batch.calls[#batch.calls + 1] = call
        if type(call.args) ~= "table" or json.is_array(call.args) or next(call.args) then
          batch.errors[call.id] = "invalid_arguments"
        else batch.first = batch.first or call.id end
      else
        siblings[#siblings + 1] = call
        if call.name == "submit_output" then terminal = true end
      end
    end
    if #batch.calls == 0 then return siblings end
    if terminal then return nil, "compaction_terminal_conflict" end
    round.batch = batch
    active[node.id] = round
    return siblings
  end

  -- Enter only after all sibling results have receipts. Keep the original
  -- selection and pre-assistant cutoff even if Options changed in the meantime.
  local function after_siblings(node, done, fail)
    local round = active[node.id]
    if not round or not round.batch then return done() end
    local batch = round.batch
    local function finish(_, receipt)
      active[node.id] = nil
      settle(round, receipt)
      round.turn.compaction_commit = receipt and receipt.epoch_id
      done()
    end
    round.fail = function(err)
      active[node.id] = nil
      settle(round, nil, err)
      fail(err)
    end
    if not batch.first then return finish() end
    read(round, round.turn.watermark, function(view)
      local allowed, err = policy.self_eligibility(round.policy, view.policy_state, {
        kind = round.ready.capability.kind, provider = round.provider, model = round.model, history_id = view.history_id })
      if not allowed then
        for _, call in ipairs(batch.calls) do batch.errors[call.id] = batch.errors[call.id] or err end
        return finish()
      end
      compact(round, view, batch.first, finish)
    end)
  end

  -- Close the turn only after any self calls have their authoritative result.
  -- A checkpoint can win the race with cancellation, even before its readback.
  local function cancel(node, close)
    local round = active[node.id]
    if not round then return close() end
    -- Rejected sibling feedback invalidates the whole batch before any self call runs.
    if round.turn.firing_error then
      active[node.id] = nil
      return close()
    end
    local function finish(receipt, err)
      active[node.id] = nil
      settle(round, receipt, err)
      close()
    end
    if round.completed and not round.delivered then
      round.resume = function() finish(nil, "compaction_interrupted") end
      round.fail = function(err) finish(nil, err) end
      return
    end
    local wait = pending[round.wait]
    if wait and wait.command.kind == conversation.context_compact_request.kind then
      if wait.cancelled then return end
      wait.cancelled = finish
      publish(conversation.context_compact_cancel { conversation_id = round.id,
        request_id = round.wait, reason = "compaction_interrupted" })
      return
    end
    if wait then pending[round.wait] = nil end
    if round.checkpoint then return finish(round.checkpoint) end
    finish(nil, "compaction_interrupted")
  end

  return { before = before, receive = receive, cancel = cancel,
    success = success, split = split, after_siblings = after_siblings }
end

return M
