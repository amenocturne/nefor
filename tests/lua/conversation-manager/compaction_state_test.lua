-- A conversation that gets too long: the notice to the model, the compaction, and
-- what the model reads afterwards.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local policy = require("nefor.compaction_policy")
local domain, eq = T.domain, T.eq
local thresholds = assert(policy.validate { soft_percent = 60, step_percent = 10, hard_percent = 90 })

-- The model hears once per threshold that its context fills up. Only a request
-- that got its answer counts as told.
do
  local chat = T.chat()
  chat.message("rules", "system", "rules")
  chat.message("first", "user", "first")
  local function context(model) return chat.context { provider = "p", model = model or "m" } end
  local function state() return context().policy_state end
  local function decide(tokens)
    return assert(policy.preflight(thresholds, state(), { kind = "completed_response", total_tokens = tokens }, 100))
  end
  local function bound(id, fields)
    local c = context()
    local out = { notice_id = id, epoch_id = c.policy_state.epoch_id, provider = "p", model = "m", history_id = c.history_id }
    for key, value in pairs(fields) do out[key] = value end
    return out
  end
  local function notice(id)
    return bound(id, { message_id = id .. ":message", expected_watermark = context().watermark, text = "nearly full",
      milestone_percent = 80, measured_percent = 81, total_tokens = 81, regular_window = 100 })
  end

  eq({ decide(59).kind, decide(81).kind, decide(90).kind }, { "Allow", "Notice", "Compact" })
  eq(decide(81).notice_data.milestone_percent, 80)
  chat.add("context_notice_appended", notice("n"))
  eq({ context().messages[3].role, context().messages[3].text }, { "system", "nearly full" })
  eq(decide(81).kind, "Allow")
  chat.refuses("notice_pending", "context_notice_appended", notice("another"))

  local first = bound("n", { request_id = "first", context_watermark = context().watermark })
  chat.refuses("notice_request_mismatch", "context_notice_delivered", first)
  chat.add("context_notice_included", first)
  eq({ state().notified_through, state().delivered_notice_id }, { 80 })
  -- That request failed; its retry carries the same notice.
  local retry = bound("n", { request_id = "retry", context_watermark = context().watermark })
  chat.add("context_notice_included", retry)
  for field, code in pairs { request_id = "notice_request_mismatch", model = "stale_notice_binding", epoch_id = "stale_notice_binding" } do
    local stale = domain.copy(retry)
    stale[field] = "other"
    chat.refuses(code, "context_notice_delivered", stale)
  end
  local asks = { kind = "supported", provider = "p", model = "m", history_id = context().history_id }
  local allowed, code = policy.self_eligibility(thresholds, state(), asks)
  eq({ allowed == nil, code }, { true, "compaction_notification_required" })
  chat.add("context_notice_delivered", retry)
  eq({ state().delivered_notice_id, state().outstanding_notice }, { "n" })
  eq(policy.self_eligibility(thresholds, state(), asks).kind, "Allowed")
  eq(decide(81).kind, "Allow")

  chat.add("response_usage_recorded", { provider = "p", model = "m", request_id = "retry",
    latest_response_usage = { kind = "completed_response", total_tokens = 81 } })
  eq(context().latest_response_usage.total_tokens, 81)
  eq(context("other").latest_response_usage, nil)

  -- A rewind to before the notice takes it back.
  chat.rewind("first")
  eq(state().delivered_notice_id, nil)
  chat.refuses("stale_notice_binding", "context_notice_included", retry)
  chat.message("instead", "user", "new branch")
  chat.add("context_notice_appended", notice("later"))
  eq(state().outstanding_notice.notice_id, "later")
  chat.reopens()
end

-- What is compacted is fixed when the compaction is accepted, and never cuts a
-- tool call from its result.
do
  local chat = T.chat()
  chat.message("rules", "system", "rules")
  chat.message("first", "user", "first")
  chat.message("second", "user", "second")
  local function accepted(request_id, sequence)
    return (T.projection.accepted_compaction(chat.state(), request_id, sequence))
  end

  local stopped = chat.compact("stopped", 3)
  chat.refuses("compaction_pending", "context_compaction_requested", chat.compaction("at once", 3))
  chat.refuses("stale_compaction_binding", "context_compaction_completed", chat.compacted(stopped, { provider = "other" }))
  chat.add("context_compaction_failed", chat.failed(stopped))
  chat.refuses("compaction_request_terminal", "context_compaction_completed", chat.compacted(stopped))

  -- The model compacts by itself: it calls a tool, whose result comes later.
  chat.add("message_started", { message_id = "calls", role = "assistant" })
  chat.call("calls", "self", "self_compact")
  chat.add("message_completed", { message_id = "calls" })
  eq(chat.context({ view = "model" }).safe_history_cutoff, 3)
  chat.refuses("unsafe_history_cutoff", "context_compaction_requested", chat.compaction("unsafe", 4))
  local request = chat.compaction("safe", 3, { trigger = "self", tool_call_id = "self", provider_options = { service_tier = "fast" } })
  local _, recorded = chat.add("context_compaction_requested", request)
  local input = assert(accepted("safe", recorded.sequence))
  eq(T.texts(input.context.messages), { "rules", "first", "second" })
  eq({ input.request.provider_options.service_tier, input.context.tail_messages }, { "fast" })
  eq(accepted("safe", recorded.sequence - 1), nil)

  chat.add("context_compaction_completed", chat.compacted(request))
  chat.add("tool_result_recorded", { exchange_id = "x:self", result = { status = "compacted" } })
  chat.add("message_started", { message_id = "result", role = "tool", tool_call_id = "self" })
  chat.add("message_completed", { message_id = "result" })
  local context = chat.context()
  eq({ context.policy_state.epoch_id, context.compaction.checkpoint.artifact.data }, { "safe", "safe" })
  eq({ #context.messages, #context.tail_messages }, { 5, 2 })
  eq(context.tail_messages[1].tool_calls[1].id, context.tail_messages[2].tool_call_id)
  eq(chat.context { provider = "p", model = "other" }.compaction, nil)
  eq(accepted("safe", recorded.sequence), input)

  chat.add("context_compaction_completed", chat.compacted(chat.compact("again", 5),
    { optional_usage = { kind = "completed_response", total_tokens = 7 } }))
  eq(chat.context().latest_response_usage.total_tokens, 7)
  -- A checkpoint of five messages is no use for the first two.
  _, recorded = chat.add("context_compaction_requested", chat.compaction("short", 2))
  local prefix = accepted("short", recorded.sequence).context
  eq({ #prefix.messages, prefix.compaction, prefix.tail_messages }, { 2 })
  chat.reopens()
end

-- The same on the bus. Every command gets an answer that carries its own ids.
do
  local bus = T.bus()
  bus.create("c")
  bus.message("c", "first", "user", "first")
  local function context() return bus.reader:context("c", { provider = "p", model = "m" }) end
  local function command(kind, fields)
    fields = domain.copy(fields)
    fields.kind, fields.conversation_id = "conversation.context." .. kind, fields.conversation_id or "c"
    return bus.send(fields)
  end
  local function short(reply) return reply.kind:gsub("conversation.context.", "", 1) .. " " .. tostring(reply.code) end

  eq(short(command("notice.bind", { command_id = "bind", request_id = "r", conversation_id = "missing" })),
    "notice.rejected conversation_not_found")
  local reply = command("notice.append", { command_id = "append", expected_watermark = 99 })
  eq({ reply.kind, reply.command_id }, { "conversation.context.notice.rejected", "append" })
  reply = command("notice.append", { command_id = "append", expected_watermark = context().watermark, text = "notice",
    notice_data = { milestone_percent = 80, measured_percent = 81, total_tokens = 81, regular_window = 100 } })
  eq({ reply.kind, reply.command_id, reply.request_id }, { "conversation.context.notice.accepted", "append" })
  local receipt = reply.receipt
  local ids = { notice_id = receipt.notice_id, epoch_id = receipt.epoch_id, request_id = "r", provider = "p", model = "m",
    history_id = context().history_id }
  ids.command_id, ids.context_watermark = "bind", receipt.watermark
  reply = command("notice.bind", ids)
  eq({ reply.kind, reply.command_id, reply.request_id }, { "conversation.context.notice.accepted", "bind", "r" })
  ids.command_id, ids.context_watermark, ids.response_id = "acknowledge", nil, "round"
  reply = command("notice.acknowledge", ids)
  eq({ reply.kind, reply.command_id, reply.duplicate }, { "conversation.context.notice.accepted", "acknowledge", false })
  local again = command("notice.acknowledge", ids)
  eq({ again.duplicate, again.receipt.watermark }, { true, reply.receipt.watermark })
  eq(context().policy_state.delivered_notice_id, receipt.notice_id)

  local function request(id)
    local c = context()
    return { request_id = id, provider = "p", model = "m", epoch_id = c.policy_state.epoch_id, history_id = c.history_id,
      context_watermark = c.watermark, history_cutoff = 1, trigger = "manual" }
  end
  local function checkpoint(of, fields)
    local out = domain.copy(of)
    out.checkpoint = { provider = "p", model = "m", format = "test", artifact = "made by the provider" }
    out.compatibility = { provider = "p", model = "m", format = "test" }
    for key, value in pairs(fields or {}) do out[key] = value end
    return out
  end
  local function pending() local op = context().pending_compaction; return op and op.request_id end
  local function change() return bus.said[#bus.said].change end

  local missing = request("missing")
  missing.conversation_id = "missing"
  eq(short(command("compact.request", missing)), "compact.rejected conversation_not_found")
  local first = request("first")
  eq({ short(command("compact.request", first)), pending() }, { "compact.accepted nil", "first" })
  local invoke = { kind = "conversation.provider.invoke.request", conversation_id = "c", request_id = "turn", provider = "p" }
  eq(bus.send(invoke).code, "compaction_pending")
  command("compact.complete", checkpoint(first))
  eq({ change().kind, change().context, change().compaction.checkpoint }, { "context_compaction_completed" })
  eq({ context().compaction.checkpoint.artifact, #context().tail_messages, #context().messages }, { "made by the provider", 1, 2 })
  -- The agent loop learns of the checkpoint, not what is in it.
  local view = bus.ask("c", { view = "model", provider = "p", model = "m" }).context
  eq({ view.compaction.request_id, view.compaction.checkpoint, view.history_length }, { "first", nil, 2 })
  eq(bus.ask("c", { view = "model", provider = "p", model = "other" }).context.compaction, nil)

  local cancelled = request("cancelled")
  command("compact.request", cancelled)
  reply = command("compact.cancel", { request_id = "cancelled", reason = "stop" })
  eq({ reply.kind, reply.request_id, pending() }, { "conversation.context.compact.cancelled", "cancelled" })
  eq(short(command("compact.cancel", { request_id = "cancelled" })), "compact.rejected compaction_request_not_pending")
  command("compact.complete", checkpoint(cancelled))
  eq(context().compaction.request_id, "first", "a result after the cancel counts for nothing")

  -- A result that can't be recorded ends the compaction. Somebody else's doesn't.
  local broken = request("broken")
  command("compact.request", broken)
  command("compact.complete", checkpoint(broken, { model = "other" }))
  eq(pending(), "broken")
  command("compact.complete", checkpoint(broken, { optional_usage = { kind = "completed_response", total_tokens = -1 } }))
  eq({ change().kind, change().compaction.error.code, change().compaction.error.message },
    { "context_compaction_failed", "compaction_commit_rejected", "invalid_response_usage" })
  eq({ context().policy_state.epoch_id, pending() }, { "first" })

  -- Nefor stops during a compaction. The reopened session goes on without it.
  command("compact.request", request("abandoned"))
  local reopened = T.bus()
  reopened.actor.read_old(bus.rows, #bus.rows)
  reopened.send({ kind = "sessions.session_start", session_id = "s", producer_id = "next" }, "sessions")
  eq(reopened.said[2].change.compaction.error.code, "compaction_interrupted")
  eq(reopened.send(invoke).kind, "conversation.provider.invoke")
end
