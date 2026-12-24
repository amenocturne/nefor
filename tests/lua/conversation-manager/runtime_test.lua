-- The manager on the bus: what it takes, what it records, and what it answers.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local runtime = require("libs.conversation-manager.runtime")
local json, eq = nefor.json, T.eq

-- It numbers the facts, once each. A fact it can't take is refused aloud.
do
  local bus = T.bus()
  bus.send({ kind = "sessions.session_start", session_id = "s", producer_id = "producer" }, "sessions")
  local recorded = bus.create("c")
  eq({ recorded.event.kind, recorded.event.sequence, recorded.event.event_id, recorded.session_id }, { "created", 1, "c:1", "s" })
  eq(bus.state("c").last_sequence, 1, "it hears itself on the bus")

  local fact = { kind = "message_started", event_id = "m", conversation_id = "c", message_id = "m", role = "user" }
  bus.send { kind = "conversation.fact.append", fact = fact }
  local reply = bus.send { kind = "conversation.fact.append", fact = fact }
  eq({ reply.kind, reply.duplicate, reply.event.sequence }, { "conversation.fact.recorded", true, 2 })
  fact.message_id = "other"
  reply = bus.send { kind = "conversation.fact.append", fact = fact }
  eq({ reply.kind, reply.code, reply.event_id }, { "conversation.fact.rejected", "event_id_conflict", "m" })
  eq(bus.state("c").last_sequence, 2)
end

-- A turn as it is recorded, and what a model reads of it.
do
  local bus = T.bus()
  bus.create("c")
  bus.add("c", "turn_started", { turn_id = "turn", run_id = "run" })
  bus.message("c", "user", "user", "question", { turn_id = "turn", delivery_id = "queued" })
  bus.add("c", "message_started", { turn_id = "turn", message_id = "answer", role = "assistant" })
  bus.add("c", "content_chunk_appended", { message_id = "answer", chunk = { kind = "reasoning", data = "think" } })
  bus.add("c", "content_chunk_appended", { message_id = "answer", chunk = { kind = "text", data = "answer" } })
  bus.add("c", "tool_exchange_started", { exchange_id = "x", message_id = "answer", tool_name = "read_file" })
  bus.add("c", "tool_call_completed", { exchange_id = "x", call = { id = "call", name = "read_file", arguments = { path = "x" } } })
  bus.add("c", "tool_result_recorded", { exchange_id = "x", result = { text = "data" }, completion_delivery = "async" })
  bus.add("c", "message_completed", { message_id = "answer", model = "m", duration_ms = 42 })
  bus.add("c", "message_started", { turn_id = "turn", message_id = "result", role = "tool", tool_call_id = "call" })
  bus.add("c", "message_completed", { message_id = "result" })
  bus.add("c", "turn_completed", { turn_id = "turn", run_id = "run" })

  bus.message("c", "came back", "user", "[mag_run(run_id=sub) result] payload", { input_cause = "internal_async_completion" })
  local snapshot = bus.ask("c")
  eq({ snapshot.kind, snapshot.request_id, snapshot.found }, { "conversation.context.snapshot", "read", true })
  local where, sequence = snapshot.context, bus.state("c").last_sequence
  eq({ where.history_length, where.safe_history_cutoff, where.history_id, where.watermark }, { 4, 4, "came back", sequence })
  eq(where.messages, nil, "the messages don't go over the bus")
  local read = bus.store:context("c").messages
  eq({ read[1].content, read[2].content, read[3].content.text, read[4].content },
    { "question", "answer", "data", "[mag_run(run_id=sub) result] payload" })
  eq(read[2].tool_calls, { { id = "call", name = "read_file", arguments = { path = "x" } } })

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
  local head = bus.state("c").head
  local function rewind(request_id, message_id)
    return bus.send { kind = "conversation.rewind.request", request_id = request_id, conversation_id = "c",
      message_id = message_id, expected_head = head }
  end
  local active = bus.send { kind = "conversation.active.set", request_id = "active", conversation_id = "c" }
  eq({ active.kind, active.event.kind, active.event.conversation_id, active.session_id }, { "conversation.fact.recorded", "active_selected", "c", "s" })

  eq(rewind("missing", "missing").code, "invalid_rewind_target")
  local said, sent = #bus.said, #bus.rows
  local committed = rewind("back", "edit")
  eq({ committed.kind, #bus.said }, { "conversation.fact.recorded", said + 1 })
  eq({ committed.event.kind, committed.event.request_id, committed.event.target_history_id }, { "rewind_committed", "back", "edit" })
  for i = sent + 1, #bus.rows do assert(#bus.rows[i].payload < 1024, "a rewind sent the conversation again") end
  local after = bus.store:context("c").messages
  eq({ bus.state("c").pending_edit.text, #after, #after[1].content }, { "edit me", 1, #large })

  local again = rewind("back", "edit")
  eq({ again.duplicate, again.event.sequence }, { true, committed.event.sequence })
  eq(rewind("back", "missing").code, "event_id_conflict")
  local stale = rewind("late", "edit")
  eq({ stale.kind, stale.code, stale.context },
    { "conversation.rewind.rejected", "stale_rewind_target", { expected_head = "edit", actual_head = "kept" } })
  bus.create("another agent")
  eq(bus.ask(nil, { scope = "active_lead" }).conversation_id, "c")
  -- The one of the session is still known when it opens again.
  local reopened = T.bus()
  reopened.actor.read_old(bus.rows, #bus.rows)
  eq(reopened.ask(nil, { scope = "active_lead" }).conversation_id, "c")
end

-- A model request goes to the provider by way of the manager, once the facts
-- before it are in.
do
  local bus = T.bus()
  bus.create("c")
  bus.message("c", "user", "user", "question")
  local function invoke(fields)
    fields.kind, fields.provider = "conversation.provider.invoke.request", "p"
    return bus.send(fields)
  end
  eq(invoke({ request_id = "r", conversation_id = "missing" }).code, "conversation_not_found")
  eq(invoke({ request_id = "r", conversation_id = "c", context_watermark = 999 }).code, "conversation_watermark_stale")

  local schema = json.decode '{"type":"object","required":[],"properties":{"tags":{"type":"array","prefixItems":[]}}}'
  local settings = {
    model = "m", reasoning_effort = "high", notice_id = "notice", epoch_id = "epoch",
    provider_options = { service_tier = "fast", nested = { retained = true } }, tools = json.decode "[]", output_schema = schema,
    tool_specs = { { name = "write_output", description = "draft", parameters = schema, execution = { kind = "routed" } } },
  }
  local request = T.domain.copy(settings)
  request.request_id, request.conversation_id, request.context_watermark = "r", "c", bus.state("c").last_sequence
  local sent = invoke(request)
  eq({ sent.kind, sent.request_id, sent.conversation_id, sent.provider, sent.watermark },
    { "conversation.provider.invoke", "r", "c", "p", bus.state("c").last_sequence })
  for field, value in pairs(settings) do eq(sent[field], value, field) end
  assert(json.is_array(sent.tools) and json.is_array(sent.tool_specs[1].parameters.properties.tags.prefixItems))

  local function reported(event, fields)
    fields = fields or {}
    fields.kind, fields.event = "conversation.provider.event.reported", event
    fields.request_id, fields.provider = fields.request_id or "r", fields.provider or "p"
    return bus.send(fields)
  end
  local function tokens()
    local usage = T.projection.response_usage(bus.state("c"))
    return usage and usage.latest_response_usage.total_tokens
  end
  local event = reported("text_delta", { text = "hello", provider_detail = { opaque = true } })
  eq({ event.kind, event.conversation_id, event.text, event.provider_detail.opaque },
    { "conversation.provider.event", "c", "hello", true })
  reported("usage", { model = "m", latest_response_usage = { kind = "completed_response", total_tokens = 55 } })
  eq(tokens(), 55)
  reported("usage", { latest_response_usage = { kind = "completed_response", total_tokens = 56 } })
  eq(tokens(), 56, "a request can be measured again")
  local other = { kind = "completed_response", total_tokens = 999 }
  reported("usage", { request_id = "old", model = "m", latest_response_usage = other })
  reported("usage", { model = "another", latest_response_usage = other })
  for _, last in ipairs { "completed", "error", "failed" } do
    eq(reported(last).kind, "conversation.provider.event")
    eq(reported("text_delta", { text = "late" }), nil)
    invoke({ request_id = "r", conversation_id = "c" })
  end
  eq(tokens(), 56)

  invoke({ request_id = "r2", conversation_id = "c" })
  local cancelled = bus.send { kind = "conversation.provider.cancel.request", request_id = "r2", provider = "p" }
  eq({ cancelled.kind, cancelled.conversation_id }, { "conversation.provider.cancel", "c" })
  eq(reported("text_delta", { request_id = "r2", text = "late" }), nil)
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
  local recorded = bus.add("c", "message_started", { message_id = "m", role = "user" })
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
  local second = T.row({ kind = "conversation.fact.recorded", event = { kind = "wat", event_id = "bad", conversation_id = "c" } },
    "conversation-manager")
  eq({ runtime.validate_import { bus.rows[1], second } },
    { nil, "conversation fact rejected at line 3: unknown_event_kind" }) -- the first line is the header
  local reopened = T.bus()
  reopened.actor.read_old(bus.rows, #bus.rows)
  eq(#reopened.said, 0, "a reopened session says nothing again")
  eq(reopened.send(proposal).duplicate, true)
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
  local reply = reopened.ask(nil, { scope = "active_lead", provider = "boot", model = "boot-model" })
  eq(reply.found, true)
  eq(reply.last_generation, last_turn or nil)
end
