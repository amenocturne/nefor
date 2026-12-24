-- Nefor can be killed after any fact. The session opens again, and goes on as if the turn
-- had been stopped there.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local eq, domain = T.eq, T.domain

-- A turn in which the model calls two tools, and nefor compacts the conversation.
local bus = T.bus()
bus.create("c")
bus.message("c", "before", "user", "earlier")
bus.add("c", "turn_started", { turn_id = "t" })
bus.message("c", "prompt", "user", "question", { turn_id = "t" })
bus.add("c", "message_started", { message_id = "answer", role = "assistant", turn_id = "t" })
bus.add("c", "content_chunk_appended", { message_id = "answer", chunk = { kind = "text", data = "I look" } })
local function call(id)
  bus.add("c", "tool_exchange_started", { message_id = "answer", exchange_id = "x:" .. id, tool_call_id = id, tool_name = "read" })
  bus.add("c", "tool_call_completed", { exchange_id = "x:" .. id, call = { tool_call_id = id, name = "read", arguments = { path = id } } })
end
call("one")
call("two")
bus.add("c", "message_completed", { message_id = "answer" })
for _, id in ipairs { "one", "two" } do
  bus.add("c", "message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id, turn_id = "t" })
  bus.add("c", "tool_result_recorded", { exchange_id = "x:" .. id, result = "text of " .. id, allocation = "continuation" })
  bus.add("c", "message_completed", { message_id = "r:" .. id })
end
local context = bus.store:context("c")
local compaction = { request_id = "compact", conversation_id = "c", provider = "p", model = "m", trigger = "manual",
  epoch_id = context.policy_state.epoch_id, history_id = context.history_id, context_watermark = context.watermark,
  history_cutoff = context.history_length, kind = "conversation.context.compact.request" }
eq(bus.send(compaction).kind, "conversation.context.compact.accepted")
bus.add("c", "context_compaction_failed", { request_id = "compact", error = { code = "failed", message = "no" } })
bus.add("c", "message_started", { message_id = "last", role = "assistant", turn_id = "t" })
bus.add("c", "message_interrupted", { message_id = "last" })
bus.add("c", "turn_interrupted", { turn_id = "t", detail = { reason = "stopped" } })

local function open_again(rows)
  local again = T.bus()
  again.actor.read_old(rows, #rows)
  local file = table.move(rows, 1, #rows, 1, {})
  again.rows = file
  again.send({ kind = "sessions.session_start", session_id = "s", producer_id = "next" }, "sessions")
  return again
end

local seen = {}
for count = 2, #bus.rows do
  local rows = table.move(bus.rows, 1, count, 1, {})
  local again = open_again(rows)
  local c = again.state("c")
  local at = "after row " .. count
  for _, said in ipairs(again.said) do
    eq(said.kind, "conversation.fact.recorded", at)
    seen[said.event.kind] = true
  end
  for _, turn in ipairs(c.turns) do assert(turn.status ~= "open", at) end
  for _, message in ipairs(c.messages) do assert(message.status ~= "open", at) end
  eq(domain.pending_compaction(c), nil, at)

  -- A provider wants the result of every call right behind it.
  local read = again.store:context("c")
  eq(read.safe_history_cutoff, #read.messages, at)
  local waiting = {}
  for _, message in ipairs(read.messages) do
    if message.role == "tool" then
      eq(waiting[message.tool_call_id], true, at)
      waiting[message.tool_call_id] = nil
      local text = message.content
      assert(text == "text of " .. message.tool_call_id
        or text == "[tool error] Nefor stopped before this tool returned", at .. ": " .. text)
    else
      eq(next(waiting), nil, at)
    end
    for _, made in ipairs(message.tool_calls) do
      eq(type(made.arguments), "table", at)
      waiting[made.id] = true
    end
  end
  eq(next(waiting), nil, at)

  -- The person goes back, and nothing is ended twice.
  eq(#open_again(again.rows).said, 0, at)
  local first = c.message_by_id.before
  if first and first.status == "completed" then
    local back = again.send { kind = "conversation.rewind.request", request_id = "back", conversation_id = "c",
      message_id = "before", expected_head = c.head }
    eq(back.event and back.event.kind, "rewind_committed", at)
  end
end
for _, kind in ipairs { "tool_call_completed", "tool_error_recorded", "message_started", "message_completed",
  "message_interrupted", "context_compaction_failed", "turn_interrupted" } do assert(seen[kind], kind) end
eq(#open_again(bus.rows).said, 0, "a turn that ended is left alone")
