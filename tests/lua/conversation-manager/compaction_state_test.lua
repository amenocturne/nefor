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
  eq({ context().messages[3].role, context().messages[3].content }, { "system", "nearly full" })
  eq(decide(81).kind, "Allow")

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
  chat.message("later", "assistant", "goes on")
  asks.history_id = context().history_id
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

-- After a compaction the model still has its system prompt and the skills of the projects it
-- works in. What it was told in a turn went with that turn.
do
  local chat = T.chat()
  chat.message("rules", "system", "rules")
  chat.message("prompt", "user", "prompt")
  chat.message("skills", "system", "skills of a project", { visibility = "diagnostic" })
  chat.add("turn_started", { turn_id = "turn" })
  chat.message("correction", "system", "call it again", { turn_id = "turn", visibility = "diagnostic" })
  local context = chat.context()
  chat.add("context_notice_appended", { notice_id = "n", message_id = "n:message", turn_id = "turn",
    epoch_id = context.policy_state.epoch_id, provider = "p", model = "m", history_id = context.history_id,
    expected_watermark = context.watermark, text = "nearly full", milestone_percent = 80, measured_percent = 81,
    total_tokens = 81, regular_window = 100 })
  chat.add("turn_completed", { turn_id = "turn" })
  chat.add("context_compaction_completed", chat.compacted(chat.compact("first", 5)))
  chat.message("other skills", "system", "skills of another project", { visibility = "diagnostic" })
  chat.message("next", "user", "next")
  local function short() return T.texts(chat.context().short_messages) end
  eq(short(), { "rules", "skills of a project", "skills of another project", "next" })
  eq(#chat.context().messages, 7)
  chat.add("context_compaction_completed", chat.compacted(chat.compact("second", 7)))
  eq(short(), { "rules", "skills of a project", "skills of another project" })
  -- With a rewind to before a compaction, all is as it was then.
  chat.rewind("prompt")
  eq(chat.context().compaction, nil)
  eq(T.texts(chat.context().messages), { "rules" })
  chat.reopens()
end

-- What is compacted is fixed when the compaction is accepted, and never cuts a
-- tool call from its result.
do
  local chat = T.chat()
  chat.message("rules", "system", "rules")
  chat.message("first", "user", "first")
  chat.message("second", "user", "second")
  local stopped = chat.compact("stopped", 3)
  chat.refuses("compaction_pending", "context_compaction_requested", chat.compaction("at once", 3))
  chat.refuses("compaction_pending", "rewind_committed", { target_history_id = "first", expected_head = "second" })
  chat.add("context_compaction_failed", chat.failed(stopped))
  chat.refuses("compaction_request_not_pending", "context_compaction_completed", chat.compacted(stopped))

  -- The model compacts by itself: it calls a tool, whose result comes later.
  chat.add("message_started", { message_id = "calls", role = "assistant" })
  chat.call("calls", "self", "self_compact")
  chat.add("message_completed", { message_id = "calls" })
  eq(chat.context().safe_history_cutoff, 3)
  chat.refuses("unsafe_history_cutoff", "context_compaction_requested", chat.compaction("unsafe", 4))
  chat.refuses("stale_context_watermark", "context_compaction_requested", chat.compaction("late", 3, { context_watermark = 1 }))
  for field, value in pairs { provider = "q", model = "other", epoch_id = "old", history_id = "second" } do
    chat.refuses("stale_compaction_binding", "context_compaction_requested", chat.compaction("late", 3, { [field] = value }))
  end
  local request = chat.compaction("safe", 3, { trigger = "self", tool_call_id = "self", provider_options = { service_tier = "fast" } })
  chat.add("context_compaction_requested", request)
  eq(T.texts(chat.context({ history_cutoff = 3 }).messages), { "rules", "first", "second" })
  chat.add("context_compaction_completed", chat.compacted(request))
  chat.add("tool_result_recorded", { exchange_id = "x:self", result = { status = "compacted" } })
  chat.add("message_started", { message_id = "result", role = "tool", tool_call_id = "self" })
  chat.add("message_completed", { message_id = "result" })
  local context = chat.context()
  eq({ context.policy_state.epoch_id, context.compaction.checkpoint.artifact.data }, { "safe", "safe" })
  eq(T.texts(context.short_messages)[1], "rules")
  eq({ #context.messages, #context.short_messages }, { 5, 3 })
  eq(context.short_messages[2].tool_calls[1].id, context.short_messages[3].tool_call_id)
  eq(chat.context { provider = "p", model = "other" }.compaction, nil)

  chat.add("context_compaction_completed", chat.compacted(chat.compact("again", 5)))
  -- A checkpoint of five messages is no use for the first two.
  local prefix = chat.context({ history_cutoff = 2 })
  eq({ #prefix.messages, prefix.compaction }, { 2 })
  chat.reopens()
end

-- The same on the bus. Every command gets an answer that carries its own ids.
do
  local bus = T.bus()
  bus.create("c")
  bus.message("c", "first", "user", "first")
  local function context() return bus.store:context("c", { provider = "p", model = "m" }) end
  local function command(kind, fields)
    fields = domain.copy(fields)
    fields.kind, fields.conversation_id = "conversation.context." .. kind, fields.conversation_id or "c"
    return bus.send(fields)
  end
  local function short(reply) return reply.kind:gsub("conversation.context.", "", 1) .. " " .. tostring(reply.code) end

  eq(short(command("notice.bind", { command_id = "bind", request_id = "r", conversation_id = "missing" })),
    "notice.rejected conversation_not_found")
  local function append(watermark)
    return command("notice.append", { command_id = "append", expected_watermark = watermark, text = "notice",
      provider = "p", model = "m", epoch_id = context().policy_state.epoch_id, history_id = context().history_id,
      notice_data = { milestone_percent = 80, measured_percent = 81, total_tokens = 81, regular_window = 100 } })
  end
  local reply = append(99)
  eq({ reply.kind, reply.command_id, reply.code }, { "conversation.context.notice.rejected", "append", "stale_context_watermark" })
  reply = append(context().watermark)
  eq({ reply.kind, reply.command_id, reply.request_id }, { "conversation.context.notice.accepted", "append" })
  local receipt = reply.receipt
  local ids = { notice_id = receipt.notice_id, epoch_id = receipt.epoch_id, request_id = "r", provider = "p", model = "m",
    history_id = context().history_id }
  ids.command_id, ids.context_watermark = "bind", receipt.watermark
  reply = command("notice.bind", ids)
  eq({ reply.kind, reply.command_id, reply.request_id }, { "conversation.context.notice.accepted", "bind", "r" })
  ids.command_id = "acknowledge"
  reply = command("notice.acknowledge", ids)
  eq({ reply.kind, reply.command_id, reply.operation }, { "conversation.context.notice.accepted", "acknowledge", "context_notice_delivered" })
  eq(command("notice.acknowledge", ids).receipt, reply.receipt)
  eq(context().policy_state.delivered_notice_id, receipt.notice_id)

  local function request(id)
    local c = context()
    return { request_id = id, provider = "p", model = "m", epoch_id = c.policy_state.epoch_id, history_id = c.history_id,
      context_watermark = c.watermark, history_cutoff = 1, trigger = "manual" }
  end
  local function checkpoint(of)
    local out = domain.copy(of)
    out.checkpoint = { provider = "p", model = "m", format = "test", artifact = "made by the provider" }
    return out
  end
  local function pending() local op = context().pending_compaction; return op and op.request_id end
  local function last() return bus.said[#bus.said].event end

  local missing = request("missing")
  missing.conversation_id = "missing"
  eq(short(command("compact.request", missing)), "compact.rejected conversation_not_found")
  local first = request("first")
  eq({ short(command("compact.request", first)), pending() }, { "compact.accepted nil", "first" })
  local invoke = { kind = "conversation.provider.invoke.request", conversation_id = "c", request_id = "turn", provider = "p" }
  eq(bus.send(invoke).code, "compaction_pending")
  command("compact.complete", checkpoint(first))
  eq(last().kind, "context_compaction_completed")
  eq({ context().compaction.checkpoint.artifact, #context().short_messages, #context().messages }, { "made by the provider", 1, 2 })
  -- The agent loop learns of the checkpoint, not what is in it.
  local view = bus.ask("c", { provider = "p", model = "m" }).context
  eq({ view.compaction.request_id, view.compaction.checkpoint, view.history_length }, { "first", nil, 2 })
  eq(bus.ask("c", { provider = "p", model = "other" }).context.compaction, nil)

  local cancelled = request("cancelled")
  command("compact.request", cancelled)
  reply = command("compact.cancel", { request_id = "cancelled", reason = "stop" })
  eq({ reply.kind, reply.request_id, pending() }, { "conversation.context.compact.cancelled", "cancelled" })
  eq(short(command("compact.cancel", { request_id = "cancelled" })), "compact.rejected compaction_request_not_pending")
  command("compact.complete", checkpoint(cancelled))
  eq(context().compaction.request_id, "first", "a result after the cancel counts for nothing")

  local fails = request("fails")
  command("compact.request", fails)
  fails.error = { code = "failed", message = "no" }
  command("compact.failed", fails)
  eq({ last().kind, last().error.code, context().policy_state.epoch_id, pending() }, { "context_compaction_failed", "failed", "first" })
end
