local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local domain, json = manager.domain, nefor.json
local function eq(a, b) assert(domain.equal(a, b)) end
local M = { provider = "chatgpt", model = "gpt-test" }
local provider, model = M.provider, M.model

-- Before the refactor, projection.change put this acceptance-time history
-- view on the bus and the compositor sliced the checkpoint tail after decode.
local function old_projection(conversation, event)
  local ctx = projection.context(conversation, { provider = event.provider, model = event.model,
    history_cutoff = event.history_cutoff, view = "history" })
  ctx.watermark, ctx.pending_compaction = event.context_watermark, nil
  local req = {}
  for _, key in ipairs({ "request_id", "conversation_id", "epoch_id", "history_id", "context_watermark",
      "history_cutoff", "provider", "model", "provider_options", "trigger", "tool_call_id" }) do
    req[key] = event[key]
  end
  local input = json.decode(json.encode({ request = req, context = ctx }))
  ctx = input.context
  if ctx.compaction then
    ctx.tail_messages = {}
    for i = ctx.compaction.history_cutoff + 1, #ctx.messages do
      ctx.tail_messages[#ctx.tail_messages + 1] = domain.copy(ctx.messages[i])
    end
  end
  return input
end

local format = "chatgpt.responses.compaction.v1"
function M.new(compatible, provider_options, on_recorded)
  local id = compatible and "restore" or "fallback"
  local fixture = require("libs.conversation-manager.service").new()
  local writer, history_reader = fixture:writer(), fixture:reader()
  local n = 0
  local function fact(kind, fields)
    n = n + 1
    local f = domain.copy(fields)
    f.kind, f.event_id, f.conversation_id = kind, id .. ":" .. n, id
    local state, err, _, event = writer:append(f)
    assert(state, err and err.code)
    if on_recorded then on_recorded(event) end
    return event
  end
  local function start(message_id, role, text)
    fact("message_started", { message_id = message_id, role = role, authored_prompt = role == "user" and text or nil })
    fact("content_chunk_appended", { message_id = message_id, chunk = { kind = "text", data = text } })
  end
  local function close(message_id)
    return fact("message_completed", { message_id = message_id })
  end
  local function live()
    return history_reader:context(id, { provider = provider, model = model })
  end
  local function admit(request_id, cutoff)
    local ctx = live()
    return fact("context_compaction_requested", { request_id = request_id, provider = provider, model = model,
      provider_options = provider_options,
      history_id = ctx.history_id, epoch_id = ctx.policy_state.epoch_id,
      context_watermark = ctx.watermark, history_cutoff = cutoff, trigger = "manual" })
  end
  local function complete(event, cp_format, artifact)
    fact("context_compaction_completed", { request_id = event.request_id, history_id = event.history_id,
      epoch_id = event.epoch_id, provider = provider, model = model,
      compatibility = { provider = provider, model = model, format = cp_format },
      checkpoint = { provider = provider, model = model, format = cp_format,
        artifact = { items = { { type = "compaction", encrypted_content = artifact } } } },
    })
  end
  fact("created", { provenance = { provider = provider, model = model } })
  start("prefix", "user", "prefix"); close("prefix")
  complete(admit("seed", 1), compatible and format or "opaque.other.v1", "seed artifact")
  start("late", "assistant", "late close")
  start("tail", "user", "accepted \"tail\"\\\r\n\t雪 "); close("tail")
  local tail_path = live().history_id
  local event = admit(id .. ":target", 2)
  local baseline = old_projection(writer:owned(id), event)
  eq(#baseline.context.messages, 2)
  eq(#baseline.context.tail_messages, 1)

  local function pending_delta(request)
    return { kind = "conversation.projection.delta", conversation_id = id, sequence = request.sequence,
      change = projection.change(writer:owned(id), request) }
  end
  local function add_late_facts()
    local late = close("late") -- Its history id is inside the accepted head, but it was still open then.
    start("new-tail", "assistant", "new tail"); close("new-tail")
    return late
  end
  return { id = id, reader = history_reader, event = event, baseline = baseline, delta = pending_delta(event),
    pending_delta = pending_delta, admit = admit, fact = fact,
    prefix_message = function() return writer:owned(id).message_by_id.prefix end,
    live_input = function() return old_projection(writer:owned(id), event) end,
    add_late_facts = add_late_facts, advance_checkpoint = function() complete(event, format, "advanced artifact") end,
    live = live, replace_branch = function()
      fact("rewind_committed", { target_history_id = tail_path, expected_head = live().history_id })
      start("branch", "user", "replacement branch"); close("branch")
    end,
  }
end

function M.deliver_baseline(translator, baseline)
  local plan = assert(translator.compact_context(baseline))
  translator.deliver(plan.create)
  if plan.restore then translator.deliver(plan.restore) end
  for _, msg in ipairs(plan.messages) do
    translator.deliver({ kind = translator.kinds.chat_append, chat_id = plan.chat_id, message = msg })
  end
  translator.deliver(plan.compact)
  return plan.chat_id
end

return M
