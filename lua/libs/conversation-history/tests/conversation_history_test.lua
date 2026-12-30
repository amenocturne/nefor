-- libs/conversation-history/init.lua: a conversation, put together from the messages on the bus.
local conversation = require("nefor.conversation_protocol")
local history = require("libs.conversation-history")
local provider = require("nefor.provider_protocol")

local function roles(messages)
  local list = {}
  for i, message in ipairs(messages) do list[i] = message.role end
  return table.concat(list, " ")
end

local function ask(request_id, text)
  return { kind = provider.generate.kind, conversation_id = "c", request_id = request_id,
    messages = { { role = "user", content = text } } }
end
local function answer(request_id, message, tokens)
  return { kind = provider.event.kind, event = "completed", conversation_id = "c", request_id = request_id,
    message = message, latest_response_usage = { kind = "completed_response", total_tokens = tokens } }
end
-- Something else that the provider says of a request.
local function event_of(request_id, event, fields)
  fields.kind, fields.event, fields.conversation_id, fields.request_id = provider.event.kind, event, "c", request_id
  return fields
end
local function cancel(request_id)
  return { kind = provider.cancel.kind, conversation_id = "c", request_id = request_id,
    partial = { role = "assistant", content = "The first ha" } }
end

local function after(...)
  local histories = history.new()
  history.observe(histories, conversation.opened { conversation_id = "c", run_id = "run", system = "Be brief." })
  for _, body in ipairs { ... } do history.observe(histories, body) end
  return histories
end

-- The answer and the cancel can be on their way at the same time. One of them counts.
local full = { role = "assistant", content = "The first half and the second." }
local function messages_after(...) return history.context(after(...), "c").messages end
local said = messages_after(ask("1", "Tell me."), answer("1", full), cancel("1"))
assert(roles(said) == "system user assistant" and said[3].content == full.content)
said = messages_after(ask("1", "Tell me."), cancel("1"), answer("1", full), ask("2", "Go on."))
assert(roles(said) == "system user assistant user" and said[3].content == "The first ha")

-- An answer that failed leaves what the user has read of it, and the model reads the same. It can
-- have broken off before.
local function delta(request_id, text) return event_of(request_id, "text_delta", { text = text }) end
local function retry(request_id) return event_of(request_id, "retry", {}) end
local function failed(request_id) return event_of(request_id, "failed", {}) end
for _, attempts in ipairs {
  { delta("1", "The first "), delta("1", "half") },
  { delta("1", "The first half"), retry("1") },
  { delta("1", "The first half"), retry("1"), delta("1", "\n") },
} do
  local before = after(ask("1", "Tell me."), table.unpack(attempts))
  for _, body in ipairs { failed("1"), ask("2", "Go on.") } do history.observe(before, body) end
  said = history.context(before, "c").messages
  assert(roles(said) == "system user assistant user" and said[3].content == "The first half")
end

-- When there was nothing to read, no answer is left.
for _, nothing in ipairs { retry("1"), delta("1", "\n") } do
  assert(roles(messages_after(ask("1", "Tell me."), nothing, failed("1"), ask("2", "Go on."))) == "system user user")
end

-- A service refuses arguments that aren't an object, so they are put into one.
local call = { id = "a", name = "read_file", arguments = "{ path = " }
said = messages_after(ask("1", "Read."), answer("1", { role = "assistant", content = "", tool_calls = { call } }))
assert(said[3].tool_calls[1].arguments.not_a_json_object == "{ path = ")

-- Messages can be added without asking the model.
said = messages_after(conversation.added { conversation_id = "c", messages = { { role = "user", content = "Listen." } } },
  ask("1", "Tell me."))
assert(roles(said) == "system user user" and said[2].content == "Listen.")

-- A conversation ends with the workflow of its agent, and one that nobody opened isn't known.
local gone, problem = history.context(after { kind = "workflow.ended", run_id = "run" }, "c")
assert(not gone and problem and problem.code == "conversation_not_found")
assert(history.has(after { kind = "workflow.ended", run_id = "another" }, "c"))
assert(not history.context(after(), "another") and not history.used(after(), "another"))

-- === Compactions ===

local function compact(request_id) return { kind = provider.compact.kind, conversation_id = "c", request_id = request_id } end
local function compacted(request_id)
  return { kind = provider.event.kind, event = "compacted", conversation_id = "c", request_id = request_id,
    checkpoint = "checkpoint of " .. request_id }
end
local function stop(request_id) return { kind = provider.cancel.kind, conversation_id = "c", request_id = request_id } end
local function tell(request_id, ...)
  return { kind = provider.generate.kind, conversation_id = "c", request_id = request_id, messages = { ... } }
end

-- The checkpoint stands for all that was said before the compaction. What only the system said
-- goes with it, but not that the conversation was nearly full.
local skills = { role = "system", content = "This project has skills." }
local nearly_full = { role = "system", content = "You use 65%.", until_compacted = true }
local histories = after(ask("1", "Tell me."), answer("1", full, 65), tell("2", skills, nearly_full), answer("2", full))
assert(history.used(histories, "c") == 65)
history.observe(histories, compact("k"))
assert(#history.context(histories, "c", true).messages == 6 and not history.context(histories, "c").compaction)
history.observe(histories, compacted("k"))
assert(not history.used(histories, "c"))
history.observe(histories, ask("3", "Go on."))
local context = assert(history.context(histories, "c"))
assert(context.compaction.checkpoint == "checkpoint of k")
assert(roles(context.short_messages) == "system system user" and context.short_messages[2] == skills)
assert(roles(context.messages) == "system user assistant system system assistant user")

-- An answer with calls stays in full, since the results follow it.
local calling = { role = "assistant", content = "", tool_calls = { { id = "a", name = "read_file", arguments = {} } } }
history.observe(histories, answer("3", calling, 80))
history.observe(histories, compact("l"))
local part = assert(history.context(histories, "c", true))
assert(#part.messages == 7 and roles(part.short_messages) == "system system user")
history.observe(histories, compacted("l"))
history.observe(histories, tell("4", { role = "tool", tool_call_id = "a", content = "found" }))
context = assert(history.context(histories, "c"))
assert(context.compaction.checkpoint == "checkpoint of l")
assert(roles(context.short_messages) == "system system assistant tool")

-- The checkpoint and a cancel can cross too.
local function checkpoint_after(...)
  local compaction = history.context(after(ask("1", "Tell me."), answer("1", full), ...), "c").compaction
  return compaction and compaction.checkpoint
end
assert(checkpoint_after(compact("k"), compacted("k"), stop("k")) == "checkpoint of k")
assert(not checkpoint_after(compact("k"), stop("k"), compacted("k")))
assert(checkpoint_after(compact("k"), stop("k"), compact("l"), compacted("k"), compacted("l")) == "checkpoint of l")

-- One that failed is over too. The next one is about the same part.
assert(not checkpoint_after(compact("k"), event_of("k", "failed", {}), compacted("k")))
assert(checkpoint_after(compact("k"), event_of("k", "failed", {}), compact("l"), compacted("l")) == "checkpoint of l")

-- There has to be something that no checkpoint stands for.
local function why_not(...)
  local _, reason = history.context(after(...), "c", true)
  return reason and reason.code
end
assert(why_not(compact("k")) == "nothing_to_compact")
assert(not why_not(ask("1", "Tell me."), answer("1", full), compact("k")))
assert(why_not(ask("1", "Tell me."), answer("1", full), compact("k"), compacted("k"), compact("l")) == "nothing_to_compact")

-- === Going back ===

local function rewind(length, keep)
  return conversation.rewound { conversation_id = "c", length = length, keep = keep }
end

said = messages_after(ask("1", "One."), answer("1", full), ask("2", "Two."), answer("2", full), rewind(5, 3), ask("3", "Other."))
assert(roles(said) == "system user assistant user" and said[4].content == "Other.")

-- It doesn't count while the model answers or a checkpoint is made, or after something else was
-- said.
assert(#messages_after(ask("1", "One."), rewind(2, 1)) == 2)
assert(#messages_after(ask("1", "One."), answer("1", full), compact("k"), rewind(3, 1), compacted("k")) == 3)
assert(#messages_after(ask("1", "One."), answer("1", full), rewind(2, 1)) == 3)

-- After a request or a compaction that failed it does.
assert(#messages_after(ask("1", "One."), event_of("1", "failed", {}), rewind(2, 1)) == 1)
assert(#messages_after(ask("1", "One."), answer("1", full), compact("k"), event_of("k", "failed", {}), rewind(3, 1)) == 1)

-- Behind a compaction the one before it counts again, and so does how full it was then.
histories = after(ask("1", "One."), answer("1", full, 70), compact("k"), compacted("k"),
  ask("2", "Two."), answer("2", full, 40), ask("3", "Three."), answer("3", full, 80), compact("l"), compacted("l"))
history.observe(histories, rewind(7, 5))
context = assert(history.context(histories, "c"))
assert(context.compaction.checkpoint == "checkpoint of k" and history.used(histories, "c") == 40)
assert(roles(context.short_messages) == "system user assistant")
history.observe(histories, rewind(5, 1))
context = assert(history.context(histories, "c"))
assert(not context.compaction and not history.used(histories, "c") and #context.messages == 1)

-- === A session that is opened again ===

-- How a conversation of the lead goes on when nefor was killed after these messages.
local function reopened(...)
  local open = history.new()
  history.observe(open, conversation.opened { conversation_id = "c", run_id = "run", principal = "lead", system = "Be brief." })
  for _, body in ipairs { ... } do history.observe(open, body) end
  history.observe(open, { kind = "sessions.session_start" })
  return open
end
local function reopened_messages(...) return history.context(reopened(...), "c").messages end

-- What there was of an answer stays, and a question isn't left without one.
said = reopened_messages(ask("1", "Tell me."), event_of("1", "text_delta", { text = "Wrong" }), event_of("1", "retry", {}),
  event_of("1", "text_delta", { text = "The first " }), event_of("1", "text_delta", { text = "ha" }))
assert(roles(said) == "system user assistant" and said[3].content == "The first ha")
assert(reopened_messages(ask("1", "Tell me."))[3].content == "[interrupted]")
-- After an answer broke off, that is all there is until the model says something again.
said = reopened_messages(ask("1", "Tell me."), event_of("1", "text_delta", { text = "The first " }), event_of("1", "retry", {}))
assert(said[3].content == "The first ")
assert(#reopened_messages(ask("1", "Tell me."), answer("1", full)) == 3)

-- A call that was at work has a result: that nobody knows what it did. It comes before what was
-- said meanwhile.
local two_calls = { role = "assistant", content = "",
  tool_calls = { { id = "a", name = "read_file", arguments = {} }, { id = "b", name = "write_file", arguments = {} } } }
said = reopened_messages(ask("1", "Write."), answer("1", two_calls),
  conversation.added { conversation_id = "c", messages = { { role = "tool", tool_call_id = "a", content = "found" } } },
  conversation.added { conversation_id = "c", messages = { { role = "user", content = "And?" } } })
assert(roles(said) == "system user assistant tool tool user")
assert(said[4].content == "found" and said[5].tool_call_id == "b" and said[5].tool_name == "write_file")
assert(said[5].content == "This tool was stopped halfway, so its work may be not done/partially done/fully done. "
  .. "Check before you run it again.")

-- One that the user was asked about never ran. Until they have answered, that is sure.
local approval = require("nefor.approval_protocol")
local function made(id, call_id)
  return { kind = "gate.tool.invoke", id = id, invocation = { conversation_id = "c", tool_call_id = call_id } }
end
local function results_after(...)
  local messages = reopened_messages(ask("1", "Write."), answer("1", two_calls), made("r1", "a"), made("r2", "b"), ...)
  return { messages[4].content:match("^This tool was (%l+ %l+)"), messages[5].content:match("^This tool was (%l+ %l+)") }
end
local asked = approval.gate_permission_requested { id = "r2" }
local results = results_after(asked)
assert(results[1] == "stopped halfway" and results[2] == "not run")
-- The gate takes the question back when nefor ends.
assert(results_after(asked, approval.permission_closed { id = "r2" })[2] == "not run")
assert(results_after(asked, approval.permission_decided { id = "r2", decision = "approve" })[2] == "stopped halfway")

-- A compaction doesn't go on either, so a late checkpoint is nobody's.
histories = reopened(ask("1", "Tell me."), answer("1", full), compact("k"))
history.observe(histories, compacted("k"))
assert(not history.context(histories, "c").compaction)

-- No workflow goes on, so its conversations end.
histories = after()
history.observe(histories, { kind = "sessions.session_start" })
assert(not history.has(histories, "c"))
