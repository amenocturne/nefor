-- What a conversation is made of and which facts it takes.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local manager, domain, json, eq = T.manager, T.domain, nefor.json, T.eq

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
  local done = chat.add("conversation_completed", { detail = { usage = 12 } })

  eq(done.status, "completed")
  eq(done.provenance.provider, "anthropic")
  eq(done.messages[1].chunks, chunks)
  eq(done.messages[1].terminal.usage, usage)
  eq(done.messages[1].terminal.duration_ms, 42)
  local exchange = done.exchanges[1]
  eq({ exchange.tool_call_id, exchange.arguments.path, exchange.status, exchange.completion_delivery },
    { "call-7", "x", "result", "sync" })
  eq(#done.retries, 1)
  chat.refuses("conversation_terminal", "provenance_updated", { provenance = { model = "late" } })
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
  value, err = store:apply_recorded { event_id = "created", conversation_id = "c", kind = "created", sequence = 1,
    provenance = { session = "other" } }
  eq(value, nil); eq(err.code, "event_id_conflict")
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
  chat.refuses("sequence_manager_owned", "provenance_updated", { sequence = 3, provenance = {} })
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
  local shown = chat.public().messages[1]
  eq(shown.display_text, prompt)
  eq(shown.content, typed)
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
  eq(context[1].reasoning, "why")
  eq(#context[3].tool_calls, 1)
  eq(chat.public().messages[1].content, "  \n")
end

-- A call ends once. An attempt that was thrown away gives its call id back.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "first", role = "assistant" })
  chat.call("first", "stable")
  chat.refuses("invalid_completion_delivery", "tool_result_recorded",
    { exchange_id = "x:stable", result = {}, completion_delivery = "legacy" })
  chat.add("tool_error_recorded", { exchange_id = "x:stable", error = "attempt discarded" })
  chat.refuses("tool_exchange_terminal", "tool_result_recorded", { exchange_id = "x:stable", result = {} })
  chat.add("message_interrupted", { message_id = "first", visibility = "discarded" })
  chat.add("message_started", { message_id = "second", role = "assistant" })
  chat.add("tool_exchange_started", { exchange_id = "again", message_id = "second" })
  chat.add("tool_call_completed", { exchange_id = "again", call = { id = "stable", name = "read", arguments = {} } })
  chat.add("tool_result_recorded", { exchange_id = "again", result = { status = "completed" } })
  eq(chat.state().exchange_by_tool_call_id.stable.id, "again")
end

-- Facts that a conversation refuses, each after `open` started a user message
-- "u", and an assistant message "a" with an unfinished call "x".
do
  local function open()
    local chat = T.chat()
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
    { "invalid_authored_prompt", "message_started", { message_id = "m", role = "user", authored_prompt = { "not", "text" } } },
    { "invalid_delivery_id", "message_started", { message_id = "m", role = "user", delivery_id = "" } },
    { "invalid_visibility", "message_started", { message_id = "m", role = "assistant", visibility = "hidden" } },
    { "message_id_conflict", "message_started", { message_id = "u", role = "user" } },
    { "message_not_found", "content_chunk_appended", { message_id = "missing", chunk = text } },
    { "invalid_content_chunk", "content_chunk_appended", { message_id = "a", chunk = { kind = "image" } } },
    { "invalid_content_chunk", "content_chunk_appended", { message_id = "a", chunk = { kind = "tool_call", data = "{}" } } },
    { "message_not_open", "content_chunk_appended", { message_id = "u", chunk = text } },
    { "exchange_id_conflict", "tool_exchange_started", { exchange_id = "x", message_id = "a", tool_name = "t" } },
    { "tool_call_incomplete", "tool_result_recorded", { exchange_id = "x", result = {} } },
    { "tool_call_incomplete", "message_completed", { message_id = "a" } },
    { "open_message_at_completion", "conversation_completed" },
    { "message_not_found", "retry_started", { retry_id = "r", message_id = "missing" } },
  } do open().refuses(table.unpack(case)) end

  local store = manager.new()
  local value, err = store:append { event_id = "e", conversation_id = "c", kind = "message_started", message_id = "m", role = "user" }
  eq(value, nil); eq(err.code, "created_required")
  value, err = store:append { event_id = "e", conversation_id = "c", kind = "created", provenance = "not a table" }
  eq(value, nil); eq(err.code, "invalid_provenance")
end

-- A failed or stopped conversation keeps what it had. What it had asked for can
-- still come back.
for _, ending in ipairs { "conversation_interrupted", "conversation_failed" } do
  local chat = T.chat()
  local function notice(fields)
    fields.notice_id, fields.provider, fields.model = "n", "p", "m"
    fields.epoch_id, fields.history_id = domain.policy_state(chat.state()).epoch_id, fields.history_id or chat.state().head
    return fields
  end
  chat.add("context_notice_appended", notice { message_id = "notice", text = "nearly full", expected_watermark = 1,
    milestone_percent = 80, measured_percent = 81, total_tokens = 81, regular_window = 100 })
  chat.add("context_notice_included", notice { request_id = "r", context_watermark = 2 })
  local compaction = chat.compact("compact", 0)
  chat.add("message_started", { message_id = "partial", role = "assistant" })
  chat.add("content_chunk_appended", { message_id = "partial", chunk = { kind = "text", data = "partial" } })
  local ended = chat.add(ending, { detail = { reason = "stop" } })
  eq(ended.messages[2].status, "open")
  eq(ended.messages[2].chunks[1].data, "partial")
  chat.refuses("conversation_terminal", "message_completed", { message_id = "partial" })
  chat.add("context_notice_delivered", notice { request_id = "r", context_watermark = 2, history_id = "notice" })
  chat.add("context_compaction_failed", chat.failed(compaction))
  chat.add("active_selected")
end

-- Two conversations with the same message, exchange and retry ids stay apart.
-- What a reader gets is a copy.
do
  local store = manager.new()
  local chats = { T.chat("a", store), T.chat("b", store) }
  for _, chat in ipairs(chats) do chat.add("message_started", { message_id = "m", role = "assistant" }) end
  for _, chat in ipairs(chats) do
    chat.add("content_chunk_appended", { message_id = "m", chunk = { kind = "text", data = chat.id } })
    chat.add("tool_exchange_started", { exchange_id = "x", message_id = "m", tool_name = "read" })
    chat.add("tool_call_completed", { exchange_id = "x", call = { id = "call", name = "read", arguments = { source = chat.id } } })
    chat.add("retry_started", { retry_id = "r", message_id = "m" })
  end
  for _, chat in ipairs(chats) do
    eq(store:get(chat.id).messages[1].chunks[1].data, chat.id)
    eq(store:get(chat.id).exchanges[1].arguments.source, chat.id)
  end
  local listed = store:list()
  eq({ listed[1].id, listed[2].id }, { "a", "b" })
  listed[1].messages[1].chunks[1].data = "changed"
  eq(store:get("a").messages[1].chunks[1].data, "a")
end

-- The model still reads what is hidden from the person as a diagnostic, but not
-- an answer that was thrown away. A hidden message can't become a shown one.
do
  local chat = T.chat()
  chat.message("declared", "user", "correction", { visibility = "diagnostic" })
  chat.add("message_started", { message_id = "narrowed", role = "assistant" })
  chat.add("message_completed", { message_id = "narrowed", visibility = "diagnostic" })
  chat.add("message_started", { message_id = "hidden", role = "assistant", visibility = "diagnostic" })
  chat.refuses("invalid_visibility_promotion", "message_completed", { message_id = "hidden", visibility = "transcript" })
  chat.add("message_completed", { message_id = "hidden" })
  chat.add("message_started", { message_id = "abandoned", role = "assistant" })
  chat.refuses("invalid_provider_context", "message_completed",
    { message_id = "abandoned", visibility = "discarded", provider_context = {} })
  chat.add("message_interrupted", { message_id = "abandoned", visibility = "discarded" })
  chat.message("answer", "assistant", "shown")
  local function seen(messages)
    local out = {}
    for _, message in ipairs(messages) do out[#out + 1] = message.id .. " " .. message.visibility end
    return out
  end
  eq(seen(chat.context().messages), { "declared diagnostic", "narrowed diagnostic", "hidden diagnostic", "answer transcript" })
  eq(seen(chat.public().messages), { "declared diagnostic", "narrowed diagnostic", "hidden diagnostic", "abandoned discarded",
    "answer transcript" })
end

-- What a provider wants back is for that provider. Nobody else sees it.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "a", role = "assistant" })
  chat.call("a", "web", "web_search", { query = "words" })
  chat.add("tool_result_recorded", { exchange_id = "x:web", result = { status = "completed" } })
  local private = { provider = "p", model = "m", format = "items", artifact = { items = { { encrypted_content = "sealed" } } } }
  chat.add("message_completed", { message_id = "a", provider_context = private })
  eq(chat.context().messages[1].provider_context, private)
  local public = chat.public()
  eq(json.encode(public):find("sealed", 1, true), nil)
  eq({ public.exchanges[1].tool_call_id, public.exchanges[1].arguments.query, public.exchanges[1].result.status },
    { "web", "words", "completed" })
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
  chat.message("instead", "user", "replacement")
  eq(chat.state().message_by_id.instead.parent, "answer")
  eq(T.texts(chat.public().messages), { "rules", "first", "answer one", "replacement" })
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
    local usage = chat.public().response_usage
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
  chat.reopens()
end
