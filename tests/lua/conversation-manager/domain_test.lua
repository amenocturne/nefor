-- What a conversation is made of and which facts it takes.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local manager, domain, eq = T.manager, T.domain, T.eq

-- An answer keeps its chunks in order, its tool call and what it cost.
do
  local chat = T.chat()
  chat.add("provenance_updated", { provenance = { provider = "anthropic", model = "two" } })
  chat.add("message_started", { message_id = "a", role = "assistant" })
  local chunks = {
    { kind = "text", data = "hel" }, { kind = "reasoning", data = "why" }, { kind = "structured", data = { answer = 4 } },
    { kind = "native", data = { type = "citation", index = 4 } }, { kind = "text", data = "lo" },
  }
  for _, chunk in ipairs(chunks) do chat.add("content_chunk_appended", { message_id = "a", chunk = chunk }) end
  chat.add("tool_exchange_started", { exchange_id = "x", message_id = "a", tool_name = "read" })
  chat.add("tool_call_fragment_appended", { exchange_id = "x", fragment = '{"pa' })
  chat.add("tool_call_fragment_appended", { exchange_id = "x", fragment = 'th":"x"}' })
  chat.add("tool_call_completed", { exchange_id = "x", call = { id = "call-7", name = "read", arguments = { path = "x" } } })
  chat.add("tool_result_recorded", { exchange_id = "x", result = { text = "data" }, completion_delivery = "sync" })
  chat.add("retry_started", { retry_id = "retry", message_id = "a", reason = "rate_limit", provenance = { model = "three" } })
  -- Zero and absent say different things about a cost, also after a reopen.
  local usage = { input_tokens = 7, cache_read_input_tokens = 0, billing_components = {
    { input_tokens = 3, service_tier = "standard" }, { input_tokens = 4, cache_write_input_tokens = 0, service_tier = "priority" },
  } }
  chat.add("message_completed", { message_id = "a", model = "two", duration_ms = 42, usage = usage })
  local done = chat.state()

  eq({ done.provenance.provider, done.provenance.model }, { "anthropic", "two" })
  eq(done.messages[1].chunks, chunks)
  eq(done.messages[1].terminal.usage, usage)
  eq(done.messages[1].terminal.duration_ms, 42)
  local exchange = done.exchanges[1]
  eq({ exchange.tool_call_id, exchange.arguments.path, exchange.status, exchange.completion_delivery },
    { "call-7", "x", "result", "sync" })
  chat.reopens()
end

-- Saved facts are read once each, in order, and as they were.
do
  local store = manager.new()
  local created = { event_id = "created", conversation_id = "c", kind = "created", sequence = 1, provenance = {} }
  assert(store:apply_recorded(created))
  local _, _, duplicate = store:apply_recorded(domain.copy(created))
  eq(duplicate, true)
  local value, err = store:apply_recorded { event_id = "m", conversation_id = "c", kind = "message_started",
    sequence = 3, message_id = "m", role = "user" }
  eq(value, nil); eq(err.code, "noncontiguous_sequence")
  for _, other in ipairs { { provenance = { session = "other" } }, { provenance = "none" }, {}, { provenance = {}, more = 1 } } do
    other.event_id, other.conversation_id, other.kind, other.sequence = "created", "c", "created", 1
    value, err = store:apply_recorded(other)
    eq(value, nil); eq(err.code, "event_id_conflict")
  end
  eq(store:peek("c").last_sequence, 1)
end

-- A fact that is sent again changes nothing. Another fact can't take its id.
do
  local chat = T.chat("a")
  local again = { event_id = "e", message_id = "m", role = "user" }
  chat.add("message_started", again)
  local conversation = chat.add("message_started", again)
  eq(conversation.last_sequence, 2)
  chat.refuses("event_id_conflict", "message_started", { event_id = "e", message_id = "other", role = "user" })
  local value, err = chat.store:append { event_id = "e", conversation_id = "b", kind = "created" }
  eq(value, nil); eq(err.code, "event_id_conflict")
end

-- The model gets a typed prompt as the text the person wrote. So does the input
-- when the person goes back to it.
do
  local chat = T.chat()
  local prompt = "resume me\nexactly"
  local typed = { mag_type = { version = 2, root = { kind = "named", name = "<program>.LeadInput" } }, value = { prompt = prompt } }
  chat.add("message_started", { message_id = "user", role = "user", authored_prompt = prompt })
  chat.add("content_chunk_appended", { message_id = "user", chunk = { kind = "structured", data = typed } })
  chat.add("message_completed", { message_id = "user" })
  eq(chat.context().messages[1].content, prompt)
  chat.rewind("user")
  eq(chat.state().pending_edit.text, prompt)

  chat.add("message_started", { message_id = "program", role = "user" })
  chat.add("content_chunk_appended", { message_id = "program", chunk = { kind = "structured", data = { prompt = "not written by a person" } } })
  chat.add("message_completed", { message_id = "program" })
  chat.refuses("invalid_rewind_target", "rewind_committed", { target_history_id = "program", expected_head = "program" })
end

-- A model needs some text for an answer that was stopped before it had any.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "empty", role = "assistant" })
  chat.add("content_chunk_appended", { message_id = "empty", chunk = { kind = "reasoning", data = "why" } })
  chat.add("content_chunk_appended", { message_id = "empty", chunk = { kind = "text", data = "  \n" } })
  chat.add("message_interrupted", { message_id = "empty" })
  chat.add("message_started", { message_id = "text", role = "assistant" })
  chat.add("content_chunk_appended", { message_id = "text", chunk = { kind = "text", data = "partial" } })
  chat.add("message_interrupted", { message_id = "text" })
  chat.add("message_started", { message_id = "tool", role = "assistant" })
  chat.call("tool", "call")
  chat.add("message_interrupted", { message_id = "tool" })
  local context = chat.context().messages
  eq({ context[1].content, context[2].content, context[3].content }, { "[interrupted by user]", "partial", "" })
  eq(#context[3].tool_calls, 1)
end

-- A call ends once. An attempt that was thrown away gives its call id back.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "first", role = "assistant" })
  chat.call("first", "stable")
  chat.add("tool_error_recorded", { exchange_id = "x:stable", error = "attempt discarded" })
  chat.refuses("tool_exchange_not_waiting", "tool_result_recorded", { exchange_id = "x:stable", result = {} })
  chat.add("message_interrupted", { message_id = "first", visibility = "discarded" })
  chat.add("message_started", { message_id = "second", role = "assistant" })
  chat.add("tool_exchange_started", { exchange_id = "again", message_id = "second" })
  chat.add("tool_call_completed", { exchange_id = "again", call = { id = "stable", name = "read", arguments = {} } })
  chat.add("tool_result_recorded", { exchange_id = "again", result = { status = "completed" } })
  eq(chat.state().exchange_by_tool_call_id.stable.id, "again")
end

-- Facts that a conversation refuses, each after a turn "over", a user message "u", and
-- the start of an assistant message "a" with an unfinished call "x".
do
  local function open()
    local chat = T.chat()
    chat.add("turn_started", { turn_id = "over" })
    chat.add("turn_completed", { turn_id = "over" })
    chat.add("message_started", { message_id = "u", role = "user" })
    chat.add("message_completed", { message_id = "u" })
    chat.add("message_started", { message_id = "a", role = "assistant" })
    chat.add("tool_exchange_started", { exchange_id = "x", message_id = "a", tool_name = "t" })
    return chat
  end
  local text = { kind = "text", data = "x" }
  for _, case in ipairs {
    { "created_more_than_once", "created" },
    { "unknown_event_kind", "wat" },
    { "invalid_role", "message_started", { message_id = "m", role = "robot" } },
    { "tool_call_not_found", "message_started", { message_id = "m", role = "tool", tool_call_id = "x" } },
    { "turn_not_found", "message_started", { message_id = "m", role = "user", turn_id = "missing" } },
    { "turn_not_open", "message_started", { message_id = "m", role = "user", turn_id = "over" } },
    { "turn_not_open", "turn_failed", { turn_id = "over" } },
    { "turn_id_conflict", "turn_started", { turn_id = "over" } },
    { "message_id_conflict", "message_started", { message_id = "u", role = "user" } },
    { "message_not_found", "content_chunk_appended", { message_id = "missing", chunk = text } },
    { "invalid_content_chunk", "content_chunk_appended", { message_id = "a", chunk = { kind = "image" } } },
    { "invalid_content_chunk", "content_chunk_appended", { message_id = "a", chunk = { kind = "tool_call", data = "{}" } } },
    { "message_not_open", "content_chunk_appended", { message_id = "u", chunk = text } },
    { "exchange_id_conflict", "tool_exchange_started", { exchange_id = "x", message_id = "a", tool_name = "t" } },
    { "message_not_open", "message_completed", { message_id = "u" } },
    { "message_not_open", "message_interrupted", { message_id = "u" } },
    { "message_not_open", "tool_exchange_started", { exchange_id = "y", message_id = "u", tool_name = "t" } },
    { "exchange_not_found", "tool_call_completed", { exchange_id = "missing", call = {} } },
    { "exchange_not_found", "tool_result_recorded", { exchange_id = "missing", result = {} } },
    { "tool_exchange_not_waiting", "tool_result_recorded", { exchange_id = "x", result = {} } },
  } do open().refuses(table.unpack(case)) end

  local store = manager.new()
  local value, err = store:append { event_id = "e", conversation_id = "c", kind = "message_started", message_id = "m", role = "user" }
  eq(value, nil); eq(err.code, "conversation_not_found")
  for _, fact in ipairs { { kind = "created", event_id = "e" }, { kind = "created", conversation_id = "c" } } do
    value, err = store:append(fact)
    eq(value, nil); eq(err.code, "fact_without_id")
  end
end

-- Two conversations with the same message and exchange ids stay apart.
do
  local store = manager.new()
  local chats = { T.chat("a", store), T.chat("b", store) }
  for _, chat in ipairs(chats) do chat.add("message_started", { message_id = "m", role = "assistant" }) end
  for _, chat in ipairs(chats) do
    chat.add("content_chunk_appended", { message_id = "m", chunk = { kind = "text", data = chat.id } })
    chat.add("tool_exchange_started", { exchange_id = "x", message_id = "m", tool_name = "read" })
    chat.add("tool_call_completed", { exchange_id = "x", call = { id = "call", name = "read", arguments = { source = chat.id } } })
  end
  for _, chat in ipairs(chats) do
    eq(chat.state().messages[1].chunks[1].data, chat.id)
    eq(chat.state().exchanges[1].arguments.source, chat.id)
  end
end

-- The model still reads what is hidden from the person as a diagnostic, but not
-- an answer that was thrown away.
do
  local chat = T.chat()
  chat.message("declared", "user", "correction", { visibility = "diagnostic" })
  chat.add("message_started", { message_id = "narrowed", role = "assistant" })
  chat.add("message_completed", { message_id = "narrowed", visibility = "diagnostic" })
  chat.add("message_started", { message_id = "hidden", role = "assistant", visibility = "diagnostic" })
  chat.add("message_completed", { message_id = "hidden" })
  chat.add("message_started", { message_id = "abandoned", role = "assistant" })
  chat.add("message_interrupted", { message_id = "abandoned", visibility = "discarded" })
  chat.message("answer", "assistant", "shown")
  local function seen(messages)
    local out = {}
    for _, message in ipairs(messages) do out[#out + 1] = message.id .. " " .. chat.state().message_by_id[message.id].visibility end
    return out
  end
  eq(seen(chat.context().messages), { "declared diagnostic", "narrowed diagnostic", "hidden diagnostic", "answer transcript" })
  eq(seen(chat.state().messages), { "declared diagnostic", "narrowed diagnostic", "hidden diagnostic", "abandoned discarded",
    "answer transcript" })
end

-- What a provider wants back goes back to it.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "a", role = "assistant" })
  chat.call("a", "web", "web_search", { query = "words" })
  chat.add("tool_result_recorded", { exchange_id = "x:web", result = { status = "completed" } })
  local private = { provider = "p", model = "m", format = "items", artifact = { items = { { encrypted_content = "sealed" } } } }
  chat.add("message_completed", { message_id = "a", provider_context = private })
  eq(chat.context().messages[1].provider_context, private)
  chat.reopens()
end

-- Going back to a prompt puts it in the input. What comes next follows the
-- message before it; what was there stays, unread.
do
  local chat = T.chat()
  chat.message("system", "system", "rules")
  chat.message("first", "user", "first")
  chat.message("answer", "assistant", "answer one")
  chat.message("second", "user", "second\nline")
  chat.message("left", "assistant", "answer two")
  chat.rewind("second")
  eq(chat.state().head, "answer")
  eq(chat.state().pending_edit.text, "second\nline")
  chat.refuses("stale_rewind_target", "rewind_committed", { target_history_id = "first", expected_head = "left" })
  chat.add("turn_started", { turn_id = "t" })
  chat.refuses("rewind_while_active", "rewind_committed", { target_history_id = "first", expected_head = "answer" })
  chat.add("turn_completed", { turn_id = "t" })
  chat.refuses("invalid_rewind_target", "rewind_committed", { target_history_id = "left", expected_head = "answer" })
  chat.refuses("invalid_rewind_target", "rewind_committed", { target_history_id = "second", expected_head = "answer" })
  chat.message("hint", "system", "about the project")
  eq(chat.state().pending_edit.text, "second\nline")
  chat.message("instead", "user", "replacement")
  eq(chat.state().pending_edit, nil)
  eq(chat.state().message_by_id.hint.parent, "answer")
  eq(T.texts(chat.context().messages), { "rules", "first", "answer one", "about the project", "replacement" })
  eq(chat.state().message_by_id.second.chunks[1].data, "second\nline")
  chat.reopens()
end

-- A compaction belongs to the messages it was made of: it is gone after a rewind
-- to before it, and what replaced them can get its own.
do
  local chat = T.chat()
  chat.message("system", "system", "rules")
  chat.message("old", "user", "old")
  chat.message("answer", "assistant", "old answer")
  chat.add("context_compaction_completed", chat.compacted(chat.compact("before", 3)))
  chat.rewind("old")
  chat.message("new", "user", "new")
  chat.message("newer", "assistant", "new answer")
  eq(chat.context().compaction, nil)
  eq(T.texts(chat.context().messages), { "rules", "new", "new answer" })
  chat.add("context_compaction_completed", chat.compacted(chat.compact("after", 3)))
  eq(chat.context().compaction.request_id, "after")
  chat.reopens()
end

-- How full the context is: the last answer's measurement on this branch, until a
-- compaction succeeds.
do
  local chat = T.chat()
  local function measured(total)
    chat.add("response_usage_recorded", { provider = "p", model = "m", request_id = "r" .. total,
      latest_response_usage = { kind = "completed_response", total_tokens = total } })
  end
  local function tokens()
    local usage = T.projection.response_usage(chat.state())
    return usage and usage.latest_response_usage.total_tokens
  end
  chat.message("first", "user", nil, { authored_prompt = "first" })
  measured(100)
  chat.message("second", "user", nil, { authored_prompt = "second" })
  measured(200)
  eq(tokens(), 200)
  chat.rewind("second")
  eq(tokens(), 100)
  chat.add("context_compaction_failed", chat.failed(chat.compact("fails", 0)))
  eq(tokens(), 100)
  chat.add("context_compaction_completed", chat.compacted(chat.compact("works", 0)))
  eq(tokens(), nil)
  measured(0)
  eq(tokens(), 0)
  -- An answer brings its own. One that wasn't measured changes nothing.
  local function answer(id, completion)
    chat.add("message_started", { message_id = id, role = "assistant" })
    chat.add("message_completed", { message_id = id, model = "m", completion = completion })
  end
  answer("counted", { provider = "p", latest_response_usage = { kind = "completed_response", total_tokens = 300 } })
  answer("other", { provider = "q", latest_response_usage = { kind = "completed_response", total_tokens = 1 } })
  answer("uncounted")
  eq(tokens(), 300)
  chat.reopens()
end
