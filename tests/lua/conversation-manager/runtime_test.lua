-- The manager on the bus: what it takes, what it records, and what the chat, the
-- agent loop and the providers get from it.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local runtime = require("libs.conversation-manager.runtime")
local json, eq = nefor.json, T.eq

-- It numbers the facts, once each. A fact it can't take is refused aloud.
do
  local bus = T.bus()
  bus.send({ kind = "sessions.session_start", session_id = "s", producer_id = "producer" }, "sessions")
  local change, recorded = bus.create("c")
  eq(change.kind, "conversation_created")
  eq({ recorded.event.sequence, recorded.event.event_id, recorded.session_id }, { 1, "c:1", "s" })
  eq(bus.reader:watermark("c"), 1, "it hears itself on the bus")

  local fact = { kind = "message_started", event_id = "m", conversation_id = "c", message_id = "m", role = "user" }
  bus.send { kind = "conversation.fact.append", fact = fact }
  local reply = bus.send { kind = "conversation.fact.append", fact = fact }
  eq({ reply.kind, reply.duplicate, reply.event.sequence }, { "conversation.fact.recorded", true, 2 })
  fact.message_id = "other"
  reply = bus.send { kind = "conversation.fact.append", fact = fact }
  eq({ reply.kind, reply.code, reply.event_id }, { "conversation.fact.rejected", "event_id_conflict", "m" })

  -- A saved fact out of order.
  reply = bus.send({ kind = "conversation.fact.recorded", event = { kind = "message_completed", event_id = "gap",
    conversation_id = "c", sequence = 9, message_id = "m" } }, "conversation-manager")
  eq({ reply.kind, reply.code, reply.context.expected }, { "conversation-manager.diagnostic", "noncontiguous_sequence", 3 })
  eq(bus.reader:watermark("c"), 2)
end

-- What the chat hears of a turn, and what the agent loop reads of it.
do
  local bus = T.bus()
  bus.create("c")
  local change = bus.add("c", "turn_started", { turn_id = "turn", run_id = "run" })
  eq({ change.kind, change.run_id }, { "turn_started", "run" })
  bus.message("c", "user", "user", "question", { turn_id = "turn", delivery_id = "queued" })
  bus.add("c", "message_started", { turn_id = "turn", message_id = "answer", role = "assistant" })
  bus.add("c", "content_chunk_appended", { message_id = "answer", chunk = { kind = "reasoning", data = "think" } })
  change = bus.add("c", "content_chunk_appended", { message_id = "answer", chunk = { kind = "text", data = "answer" } })
  eq(change.chunk.data, "answer")
  bus.add("c", "tool_exchange_started", { exchange_id = "x", message_id = "answer", tool_name = "read_file" })
  bus.add("c", "tool_call_completed", { exchange_id = "x", call = { id = "call", name = "read_file", arguments = { path = "x" } } })
  change = bus.add("c", "tool_result_recorded", { exchange_id = "x", result = { text = "data" }, completion_delivery = "async" })
  eq({ change.exchange.id, change.exchange.result.text, change.exchange.completion_delivery }, { "x", "data", "async" })
  change = bus.add("c", "message_completed", { message_id = "answer", model = "m", duration_ms = 42 })
  local answer = change.message
  eq({ answer.text, answer.reasoning, answer.tool_calls[1].id, answer.tool_calls[1].arguments.path, answer.terminal.duration_ms },
    { "answer", "think", "call", "x", 42 })
  eq(#change.context_messages, 1)
  bus.add("c", "message_started", { turn_id = "turn", message_id = "result", role = "tool", tool_call_id = "call" })
  change = bus.add("c", "message_completed", { message_id = "result" })
  eq({ change.message.tool_call_id, change.message.tool_exchange_id, change.message.content.text }, { "call", "x", "data" })
  eq(#change.message.chunks, 0)
  change = bus.add("c", "turn_completed", { turn_id = "turn", run_id = "run" })
  eq({ change.kind, change.message_start, change.message_end, change.watermark },
    { "turn_completed", 1, 3, bus.reader:watermark("c") })

  bus.message("c", "came back", "user", "[mag_run(run_id=sub) result] payload", { input_cause = "internal_async_completion" })
  local snapshot = bus.ask("c")
  eq({ snapshot.kind, snapshot.request_id, snapshot.found }, { "conversation.context.snapshot", "read", true })
  local context = snapshot.context
  eq({ context.messages[1].text, context.messages[2].text, context.messages[3].content.text, context.messages[4].text },
    { "question", "answer", "data", "[mag_run(run_id=sub) result] payload" })
  eq(context.messages[2].tool_calls[1].name, "read_file")
  eq(context.messages[4].input_cause, "internal_async_completion")
  eq(context.watermark, bus.reader:watermark("c"))

  local deliveries = bus.ask("c", { view = "deliveries", turn_id = "turn" }).context.messages
  eq(deliveries, { { turn_id = "turn", status = "completed", delivery_id = "queued" } })
  local history = bus.ask("c", { view = "history" }).context
  eq({ #history.messages, history.tail_messages }, { 4 })
  local model = bus.ask("c", { view = "model" }).context
  eq({ model.history_length, model.safe_history_cutoff }, { 4, 4 })
  eq({ model.messages == nil, model.tail_messages == nil, model.history_id }, { true, true, "came back" })

  local refused = bus.ask("c", { min_watermark = 999 })
  eq({ refused.kind, refused.request_id, refused.code }, { "conversation.query.rejected", "read", "conversation_watermark_stale" })
  eq(bus.ask("missing").found, false)
  local addressed = T.row { kind = "conversation.context.request", request_id = "addressed", conversation_id = "c" }
  addressed.target = "conversation-manager"
  bus.actor.receive_msg(addressed)
  eq(bus.said[#bus.said].request_id, "addressed")
end

-- The person goes back to a prompt. The answer names the message, without the
-- conversation, however large that is.
do
  local bus = T.bus()
  bus.send({ kind = "sessions.session_start", session_id = "s", producer_id = "producer" }, "sessions")
  bus.create("c")
  local large = ("z"):rep(2 * 1024 * 1024)
  bus.message("c", "kept", "system", large)
  bus.message("c", "edit", "user", "edit me")
  local head = bus.reader:conversation("c").history_head
  local function rewind(request_id, message_id)
    return bus.send { kind = "conversation.rewind.request", request_id = request_id, conversation_id = "c",
      message_id = message_id, expected_head = head }
  end
  eq(rewind("early", "edit").code, "inactive_conversation")
  local active = bus.send { kind = "conversation.active.set", request_id = "active", conversation_id = "c" }
  eq({ active.kind, active.conversation_id, active.session_id }, { "conversation.active.changed", "c", "s" })

  eq(rewind("missing", "missing").code, "invalid_rewind_target")
  local said, sent = #bus.said, #bus.rows
  local committed = rewind("back", "edit")
  eq(committed.kind, "conversation.rewind.committed")
  eq(bus.said[said + 1].event.target_history_id, "edit")
  eq(bus.said[said + 2].change.kind, "rewind_committed")
  for i = sent + 1, #bus.rows do assert(#bus.rows[i].payload < 1024, "a rewind sent the conversation again") end
  local after = bus.reader:conversation("c")
  eq({ after.pending_edit.text, #after.messages, #after.messages[1].content }, { "edit me", 1, #large })

  local again = rewind("back", "edit")
  eq({ again.duplicate, again.sequence }, { true, committed.sequence })
  eq(rewind("back", "missing").code, "event_id_conflict")
  local stale = rewind("late", "edit")
  eq({ stale.kind, stale.code }, { "conversation.rewind.rejected", "stale_rewind_target" })
end

-- A model request goes to the provider by way of the manager, once the facts
-- before it are in. It says where the conversation is, not what is in it.
do
  local bus = T.bus()
  bus.create("c")
  bus.message("c", "user", "user", "question")
  local function invoke(fields)
    fields.kind, fields.provider = "conversation.provider.invoke.request", "p"
    return bus.send(fields)
  end
  eq(invoke({ conversation_id = "c" }).code, "invalid_provider_invoke_request")
  eq(invoke({ request_id = "r", conversation_id = "missing" }).code, "conversation_not_found")
  eq(invoke({ request_id = "r", conversation_id = "c", context_watermark = 999 }).code, "conversation_watermark_stale")

  local schema = json.decode '{"type":"object","required":[],"properties":{"tags":{"type":"array","prefixItems":[]}}}'
  local settings = {
    model = "m", reasoning_effort = "high", notice_id = "notice", epoch_id = "epoch",
    provider_options = { service_tier = "fast", nested = { retained = true } }, tools = json.decode "[]", output_schema = schema,
    tool_specs = { { name = "write_output", description = "draft", parameters = schema, execution = { kind = "routed" } } },
  }
  local request = T.domain.copy(settings)
  request.request_id, request.conversation_id, request.context_watermark = "r", "c", bus.reader:watermark("c")
  request.system, request.messages = "rules", { { role = "user", content = "question" } }
  local sent = invoke(request)
  eq({ sent.kind, sent.request_id, sent.conversation_id, sent.provider, sent.watermark },
    { "conversation.provider.invoke", "r", "c", "p", bus.reader:watermark("c") })
  for field, value in pairs(settings) do eq(sent[field], value, field) end
  assert(json.is_array(sent.tools) and json.is_array(sent.tool_specs[1].parameters.properties.tags.prefixItems))
  eq({ sent.system == nil, sent.messages == nil }, { true, true })
  eq(invoke({ request_id = "r", conversation_id = "c" }).code, "provider_request_id_conflict")

  local function reported(event, fields)
    fields = fields or {}
    fields.kind, fields.event = "conversation.provider.event.reported", event
    fields.request_id, fields.provider = fields.request_id or "r", fields.provider or "p"
    return bus.send(fields)
  end
  local function tokens()
    local usage = bus.reader:conversation("c").response_usage
    return usage and usage.latest_response_usage.total_tokens
  end
  eq(reported("text_delta", { provider = "other", text = "wrong" }).code, "provider_request_mismatch")
  local event = reported("text_delta", { text = "hello", provider_detail = { opaque = true }, messages = { "no" } })
  eq({ event.kind, event.conversation_id, event.text, event.provider_detail.opaque, event.messages },
    { "conversation.provider.event", "c", "hello", true })
  reported("usage", { model = "m", latest_response_usage = { kind = "completed_response", total_tokens = 55 } })
  eq(tokens(), 55)
  local other = { kind = "completed_response", total_tokens = 999 }
  reported("usage", { request_id = "old", model = "m", latest_response_usage = other })
  reported("usage", { model = "another", latest_response_usage = other })
  eq(reported("failed", { result = { text = "hello" } }).kind, "conversation.provider.event")
  eq(tokens(), 55)
  eq(reported("text_delta", { text = "late" }).code, "provider_request_not_found")

  invoke({ request_id = "r2", conversation_id = "c" })
  local cancelled = bus.send { kind = "conversation.provider.cancel.request", request_id = "r2", provider = "p" }
  eq({ cancelled.kind, cancelled.conversation_id }, { "conversation.provider.cancel", "c" })
  eq(reported("text_delta", { request_id = "r2", text = "late" }).code, "provider_request_not_found")
end

-- An engine runs one session. A start or an end after its own is a mistake of
-- the config, and changes nothing.
do
  local bus = T.bus()
  local function session(kind, id)
    bus.send({ kind = "sessions." .. kind, session_id = id, producer_id = "producer " .. id }, "sessions")
  end
  session("session_start", "own")
  bus.create("c")
  session("session_start", "other")
  session("session_end", "own")
  local _, recorded = bus.add("c", "message_started", { message_id = "m", role = "user" })
  eq({ recorded.session_id, recorded.event.sequence }, { "own", 2 })
end

-- A session that saved a fact twice opens again, and the reopened manager still
-- knows the fact.
do
  local fact = { kind = "message_started", event_id = "start", conversation_id = "c", message_id = "m", role = "user" }
  local proposal = { kind = "conversation.fact.append", fact = fact }
  local bus = T.bus()
  bus.create("c")
  bus.send(proposal)
  eq(bus.send(proposal).duplicate, true)
  assert(runtime.validate_import(bus.rows))
  local reopened = T.bus()
  reopened.actor.read_old(bus.rows, #bus.rows)
  eq(#reopened.said, 0, "a reopened session says nothing again")
  eq(reopened.send(proposal).duplicate, true)
end

-- A finished message of plain text goes to the chat once, not in every form it
-- can be read in. The chat makes of it what it would make of the whole change.
do
  local codec = require("nefor.completed_text_projection")
  local bus = T.bus()
  bus.create("c")
  local text = { kind = "text", data = '"quoted" \\ slash\r\n\t 雪 👩🏽‍💻' }
  for _, case in ipairs {
    { id = "assistant", role = "assistant", chunks = { text, { kind = "text", data = "" }, text }, compact = true },
    { id = "user", role = "user", chunks = { text }, fields = { delivery_id = "delivery-✓" }, compact = true },
    { id = "authored", role = "user", chunks = { text }, fields = { authored_prompt = "custom input" } },
    { id = "reasoning", role = "assistant", chunks = { text, { kind = "reasoning", data = "" } } },
    { id = "native", role = "assistant", chunks = { text, { kind = "native", data = { label = "citation" } } } },
    { id = "structured", role = "assistant", chunks = { text, { kind = "structured", data = { value = "json" } } } },
    { id = "interrupted", role = "assistant", chunks = { text }, ending = "message_interrupted" },
  } do
    local fields = case.fields or {}
    fields.message_id, fields.role = case.id, case.role
    bus.add("c", "message_started", fields)
    for _, chunk in ipairs(case.chunks) do bus.add("c", "content_chunk_appended", { message_id = case.id, chunk = chunk }) end
    local change, recorded = bus.add("c", case.ending or "message_completed", { message_id = case.id, duration_ms = 42 })
    local sent = change.completed_text_message
    eq(sent ~= nil, case.compact == true, case.id)
    if sent then eq({ change.message == nil, sent.text == nil, sent.content == nil }, { true, true, true }) end
    local whole = T.projection.change(bus.state("c"), recorded.event)
    eq(codec.decode(change), json.decode(json.encode(whole)), case.id)
  end
end

-- A reopened session goes on with the model of its last turn. An effort counts
-- only with the model it was chosen for.
for _, last_turn in ipairs { false, { provider = "later", model = "later-model" } } do
  local bus = T.bus()
  bus.create("c", { surface = "lead", provider = "prior", model = "prior-model", reasoning_effort = "low" })
  bus.add("c", "active_selected")
  bus.add("c", "turn_started", { turn_id = "turn", run_id = "run", provenance = last_turn or nil })
  local reopened = T.bus()
  reopened.actor.read_old(bus.rows, #bus.rows)
  local reply = reopened.ask(nil, { scope = "active_lead", view = "model", provider = "boot", model = "boot-model" })
  eq(reply.found, true)
  eq(reply.last_generation, last_turn or nil)
end
