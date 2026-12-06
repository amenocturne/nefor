local runtime = require("libs.conversation-manager.runtime")
local service = require("libs.conversation-manager.service").new()
local json = nefor.json

local emitted = {}
local replaying = false
local actor = runtime.build({
  check_frame = function() return true end,
  json = json,
  now = function() return "2026-08-05T00:00:00Z" end,
  emit = function(payload) emitted[#emitted + 1] = payload end,
  replay_active = function() return replaying end,
  service = service,
})
local reader = service:reader()

local function envelope(body, origin, target)
  return {
    origin = origin == "sessions" and "step" or origin or "test",
    target = target,
    payload = json.encode({ type = "event", from = origin or "test", ts = "t", body = body }),
  }
end

local function receive(body, origin, target)
  actor.receive_msg(envelope(body, origin, target))
end

local function last_body()
  local decoded = json.decode(emitted[#emitted])
  return decoded.body
end

local function body_at(index)
  return json.decode(emitted[index]).body
end

local function eq(actual, expected, message)
  assert(actual == expected, (message or "values differ")
    .. ": expected " .. tostring(expected) .. ", got " .. tostring(actual))
end

receive({ kind = "sessions.session_start", session_id = "session-1", producer_id = "fixture-producer" }, "sessions")
receive({
  kind = "conversation.fact.append",
  fact = {
    event_id = "create-1",
    conversation_id = "conversation-1",
    kind = "created",
    provenance = { session = "session-1", purpose = "lead" },
  },
})

local recorded = body_at(#emitted - 1)
eq(recorded.kind, "conversation.fact.recorded")
eq(recorded.event.sequence, 1, "manager assigns first sequence")
eq(recorded.event.event_id, "create-1", "recorded ack preserves idempotency key")
eq(recorded.session_id, "session-1")
eq(last_body().kind, "conversation.projection.delta")
eq(last_body().change.kind, "conversation_created")

-- The manager sees its own canonical bus echo; applying it is an exact no-op.
receive(recorded, "conversation-manager")
eq(actor._internals.get("conversation-1").last_sequence, 1)
eq(reader:watermark("conversation-1"), 1, "injected reader sees manager writes")

receive({
  kind = "conversation.fact.append",
  fact = {
    event_id = "message-1",
    conversation_id = "conversation-1",
    kind = "message_started",
    message_id = "user-1",
    role = "user",
  },
})
eq(body_at(#emitted - 1).event.sequence, 2, "manager owns contiguous sequencing")

-- Exact producer retries acknowledge the existing canonical event.
receive({
  kind = "conversation.fact.append",
  fact = {
    event_id = "message-1",
    conversation_id = "conversation-1",
    kind = "message_started",
    message_id = "user-1",
    role = "user",
  },
})
eq(last_body().duplicate, true)
eq(last_body().event.sequence, 2)

receive({
  kind = "conversation.fact.append",
  fact = {
    event_id = "message-1",
    conversation_id = "conversation-1",
    kind = "message_started",
    message_id = "different",
    role = "user",
  },
})
eq(last_body().kind, "conversation.fact.rejected")
eq(last_body().code, "event_id_conflict")
eq(actor._internals.get("conversation-1").last_sequence, 2)

receive({ kind = "conversation.get.request", request_id = "get-1", conversation_id = "conversation-1" })
local snapshot = last_body()
eq(snapshot.kind, "conversation.snapshot")
eq(snapshot.found, true)
eq(snapshot.projection.last_sequence, 2)

receive({ kind = "conversation.list.request", request_id = "list-1" })
eq(last_body().kind, "conversation.list")
eq(#last_body().conversations, 1)

-- A targeted engine send is itself the sole logical Step entry. The actor
-- runtime exposes it to every Lua actor; the addressed actor must not mistake
-- it for a duplicate fan-out delivery and drop the command.
actor.receive_msg(envelope({
  kind = "conversation.list.request",
  request_id = "targeted-list",
}, "step", "conversation-manager"))
eq(last_body().kind, "conversation.list")
eq(last_body().request_id, "targeted-list")

-- Session transition clears the projection before incoming replay rebuilds it.
receive({ kind = "sessions.session_end", session_id = "session-1", producer_id = "fixture-producer" }, "sessions")
eq(#actor._internals.list(), 0)
eq(reader:watermark("conversation-1"), nil, "session reset updates the existing reader")
receive({ kind = "sessions.session_start", session_id = "session-2", producer_id = "fixture-producer" }, "sessions")
eq(actor._internals.session_id(), "session-2")

replaying = true
local before_command = #emitted
receive({
  kind = "conversation.fact.append",
  fact = { event_id = "ignored", conversation_id = "old", kind = "created" },
})
eq(#emitted, before_command, "replayed command is side-effect free")

receive({
  kind = "conversation.fact.recorded",
  event = {
    event_id = "replayed-create", conversation_id = "replayed", kind = "created",
    sequence = 1, provenance = { session = "session-2" },
  },
}, "recording-fixture")
eq(actor._internals.get("replayed").last_sequence, 1, "recorded facts rebuild during replay regardless of sender")
eq(reader:watermark("replayed"), 1, "replay rebuilds the shared read service")
eq(last_body().kind, "conversation.projection.delta")
eq(last_body().replay, true)
eq(last_body().session_id, "session-2", "replay projections carry canonical session authority")

local after_replay_projection = #emitted
receive({ kind = "conversation.get.request", request_id = "replayed-query", conversation_id = "replayed" })
eq(#emitted, after_replay_projection, "replayed query emits no stale projection")
replaying = false

-- Corrupt canonical history is visible and does not partially mutate state.
receive({
  kind = "conversation.fact.recorded",
  event = {
    event_id = "gap", conversation_id = "replayed", kind = "message_started",
    sequence = 3, message_id = "m", role = "user",
  },
}, "recording-fixture")
local diagnostic = last_body()
eq(diagnostic.kind, "conversation-manager.diagnostic")
eq(diagnostic.code, "noncontiguous_sequence")
eq(diagnostic.context.expected, 2)
eq(actor._internals.get("replayed").last_sequence, 1)

local function append_fact(event_id, kind, fields)
  local fact = { event_id = event_id, conversation_id = "replayed", kind = kind }
  for key, value in pairs(fields or {}) do fact[key] = value end
  receive({ kind = "conversation.fact.append", fact = fact })
  eq(body_at(#emitted - 1).kind, "conversation.fact.recorded")
  eq(last_body().kind, "conversation.projection.delta")
  return last_body()
end

local delta = append_fact("turn", "turn_started", { turn_id = "turn-1", run_id = "run-1" })
eq(delta.change.kind, "turn_started")
eq(delta.change.run_id, "run-1")
append_fact("user", "message_started", {
  turn_id = "turn-1", message_id = "user", role = "user", delivery_id = "queued-user",
})
delta = append_fact("user-text", "content_chunk_appended", {
  message_id = "user", chunk = { kind = "text", data = "question" },
})
eq(delta.change.chunk.data, "question")
append_fact("user-done", "message_completed", { message_id = "user" })

append_fact("assistant", "message_started", {
  turn_id = "turn-1", message_id = "assistant", role = "assistant",
})
append_fact("reasoning", "content_chunk_appended", {
  message_id = "assistant", chunk = { kind = "reasoning", data = "think" },
})
append_fact("answer", "content_chunk_appended", {
  message_id = "assistant", chunk = { kind = "text", data = "answer" },
})
append_fact("tool-start", "tool_exchange_started", {
  exchange_id = "call-1", message_id = "assistant", tool_name = "read_file",
})
delta = append_fact("tool-call", "tool_call_completed", {
  exchange_id = "call-1",
  call = { id = "provider-call-42", name = "read_file", arguments = { path = "x" } },
})
eq(delta.change.exchange.id, "call-1", "universal projections preserve the exchange identity")
delta = append_fact("tool-result", "tool_result_recorded", {
  exchange_id = "call-1", result = { text = "data" }, completion_delivery = "async",
})
eq(delta.change.exchange.result.text, "data", "non-continuation settlement keeps its result")
eq(delta.change.exchange.completion_delivery, "async",
  "canonical projection preserves explicit completion delivery")
delta = append_fact("assistant-done", "message_completed", {
  message_id = "assistant", model = "universal-model", duration_ms = 42,
  usage = { input_tokens = 7, output_tokens = 3 }, finish_reason = "tool_calls",
})
eq(delta.change.message.text, "answer")
eq(delta.change.message.reasoning, "think")
eq(delta.change.message.tool_calls[1].id, "provider-call-42")
eq(delta.change.message.tool_calls[1].arguments.path, "x")
eq(delta.change.message.terminal.duration_ms, 42)
eq(#delta.change.context_messages, 1, "completed assistant enters context once")

append_fact("tool-message", "message_started", {
  turn_id = "turn-1", message_id = "tool-message", role = "tool",
  tool_call_id = "provider-call-42", tool_name = "read_file",
})
delta = append_fact("tool-message-done", "message_completed", { message_id = "tool-message" })
eq(delta.change.completed_text_message, nil, "tool completion stays full")
eq(delta.change.message.tool_call_id, "provider-call-42")
eq(delta.change.message.content.text, "data", "structured tool content stays structured")
eq(delta.change.message.tool_exchange_id, "call-1", "ordered record points to the canonical settlement")
eq(#delta.change.message.chunks, 0, "ordered tool record stores no body chunk")
eq(#delta.change.context_messages, 1, "actual tool message enters context once")

delta = append_fact("turn-done", "turn_completed", {
  turn_id = "turn-1", run_id = "run-1", terminal = { output = "answer" },
})
eq(delta.change.kind, "turn_completed")
eq(delta.change.turn_id, "turn-1")
eq(delta.change.run_id, "run-1")
eq(delta.change.message_start, 1)
eq(delta.change.message_end, 3)
eq(delta.change.watermark, body_at(#emitted - 1).event.sequence)

receive({ kind = "conversation.context.request", request_id = "context-1", conversation_id = "replayed" })
local context = last_body()
eq(context.kind, "conversation.context.snapshot")
eq(context.context.history_length, 3, "user, assistant, and tool result are universal context")
eq(context.context.messages[2].tool_calls[1].name, "read_file")
eq(context.context.messages[2].tool_calls[1].id, "provider-call-42")
eq(context.context.messages[3].tool_call_id, "provider-call-42")
eq(context.context.messages[3].content.text, "data")
eq(context.context.watermark, actor._internals.get("replayed").last_sequence)

receive({ kind = "conversation.context.request", request_id = "fence", conversation_id = "replayed",
  view = "deliveries", turn_id = "turn-1" })
local deliveries = last_body().context
assert(#deliveries.messages == 1 and deliveries.messages[1].delivery_id == "queued-user")
eq(deliveries.messages[1].content, nil)
eq(deliveries.messages[1].chunks, nil)
eq(deliveries.tail_messages, nil)

append_fact("internal-turn", "turn_started", { turn_id = "turn-internal", run_id = "run-internal" })
append_fact("internal-user", "message_started", {
  turn_id = "turn-internal", message_id = "internal-user", role = "user",
  input_cause = "internal_async_completion",
})
append_fact("internal-text", "content_chunk_appended", {
  message_id = "internal-user", chunk = { kind = "text", data = "[mag_run(run_id=sub) result] payload" },
})
append_fact("internal-done", "message_completed", { message_id = "internal-user" })
append_fact("internal-turn-done", "turn_completed", { turn_id = "turn-internal", run_id = "run-internal" })
receive({ kind = "conversation.context.request", request_id = "context-internal", conversation_id = "replayed" })
local internal_context = last_body().context
eq(internal_context.messages[4].input_cause, "internal_async_completion",
  "internal completion cause survives persistence and context reconstruction")
eq(internal_context.messages[4].text, "[mag_run(run_id=sub) result] payload",
  "internal completion remains available for agent consumption")

local function context_view(view, provider, model)
  receive({ kind = "conversation.context.request", request_id = "view-" .. view,
    conversation_id = "replayed", view = view, provider = provider, model = model })
  local reply = last_body()
  eq(reply.kind, "conversation.context.snapshot")
  eq(reply.request_id, "view-" .. view)
  return reply.context
end

local frozen = reader:context("replayed")
local history = context_view("history")
eq(#history.messages, 4, "history view preserves the full transcript")
eq(history.tail_messages, nil, "history view omits the duplicate tail")
local model = context_view("model")
eq(model.messages, nil, "model view carries no history without a checkpoint")
eq(model.tail_messages, nil, "model view carries no tail without a checkpoint")
eq(model.history_length, 4, "model view keeps the history length")
eq(model.safe_history_cutoff, 4, "manual compaction obtains its safe cutoff without a transcript")
eq(model.watermark, frozen.watermark, "model view keeps the watermark")
assert(model.history_id and model.policy_state, "model view keeps history identity and policy state")
receive({
  kind = "conversation.context.compact.request", request_id = "compact-1",
  epoch_id = frozen.policy_state.epoch_id, history_id = frozen.history_id,
  history_cutoff = 4, context_watermark = frozen.watermark, trigger = "manual",
  conversation_id = "replayed", provider = "chatgpt", model = "gpt-5.6-sol",
  provider_options = { service_tier = "fast" },
})
eq(last_body().kind, "conversation.context.compact.accepted")
delta = body_at(#emitted - 1)
eq(delta.change.kind, "context_compaction_pending")
local pending_delta = delta
for key in pairs(delta.change) do
  assert(key == "kind" or key == "request_id" or key == "compaction", "unexpected pending field: " .. key)
end
local accepted = assert(reader:accepted_compaction("replayed", "compact-1", delta.sequence))
eq(#accepted.context.messages, 4, "reader supplies the acceptance-time prefix")
eq(accepted.context.watermark, frozen.watermark)
eq(accepted.context.tail_messages, nil, "no checkpoint means no distinct tail")
eq(accepted.request.provider_options.service_tier, "fast")
local function missing_binding(sequence)
  local input, err = reader:accepted_compaction("replayed", "compact-1", sequence)
  eq(input, nil)
  eq(err, nil, "an unmatched acceptance is not a reconstruction failure")
end
missing_binding(nil)
missing_binding(delta.sequence - 1)
eq(delta.change.compaction.history_cutoff, 4)
eq(delta.change.compaction.provider, "chatgpt", "pending compaction preserves routing provider")
eq(delta.change.compaction.model, "gpt-5.6-sol", "pending compaction preserves the selected model")
eq(delta.change.compaction.provider_options.service_tier, "fast",
  "pending compaction preserves opaque provider options")
receive({
  kind = "conversation.context.compact.complete",
  request_id = "compact-1",
  conversation_id = "replayed",
  epoch_id = frozen.policy_state.epoch_id, history_id = frozen.history_id,
  provider = "chatgpt", model = "gpt-5.6-sol",
  checkpoint = { provider = "chatgpt", model = "gpt-5.6-sol", format = "test", artifact = "provider-owned" },
  compatibility = { provider = "chatgpt", model = "gpt-5.6-sol", format = "test" },
})
delta = last_body()
eq(delta.change.kind, "context_compaction_completed")
eq(delta.change.context, nil, "compaction completion carries metadata, not history")
eq(delta.change.compaction.checkpoint, nil, "opaque checkpoint stays out of broadcast deltas")
missing_binding(delta.sequence) -- The completion sequence cannot bind the accepted request.
local historical = assert(reader:accepted_compaction("replayed", "compact-1", pending_delta.sequence))
assert(require("libs.conversation-manager").domain.equal(historical, accepted),
  "completion must not alter the accepted input")

receive({
  kind = "conversation.context.request",
  request_id = "context-2",
  conversation_id = "replayed",
})
context = last_body().context
eq(#context.messages, 4, "full neutral history remains universally available")
eq(#context.tail_messages, 0, "checkpoint tail begins after its cutoff")
eq(context.compaction.checkpoint.artifact, "provider-owned")
eq(context.compaction.provider, "chatgpt")

history = context_view("history")
eq(#history.messages, 4, "history view still includes the compacted prefix")
eq(history.tail_messages, nil)
model = context_view("model", "chatgpt", "gpt-5.6-sol")
eq(model.messages, nil, "compacted model view omits full history")
eq(model.tail_messages, nil, "compacted model view omits its tail")
eq(model.history_length, 4, "MAG still sees the full history length for cutoffs")
eq(model.compaction.checkpoint, nil, "coordination does not consume the opaque provider checkpoint")
local unmatched = context_view("model", "chatgpt", "other-model")
eq(unmatched.messages, nil, "a model without a matching checkpoint gets no history either")
eq(unmatched.compaction, nil, "a model without a matching checkpoint sees no checkpoint")
local local_context = reader:context("replayed")
eq(#local_context.messages, 4, "filtered replies do not trim the local reader")
eq(#local_context.tail_messages, 0)

receive({ kind = "conversation.active.set", request_id = "active-1", conversation_id = "replayed" })
local active_changed = last_body()
eq(active_changed.kind, "conversation.active.changed")
eq(active_changed.conversation_id, "replayed")
eq(actor._internals.active_conversation_id(), "replayed")
eq(active_changed.session_id, "session-2", "active projection carries canonical session authority")
eq(body_at(#emitted - 1).kind, "conversation.projection.delta")
eq(body_at(#emitted - 2).kind, "conversation.fact.recorded", "active selection is replay-safe canonical state")

-- Provider invocations are manager-mediated only after their preceding facts
-- have folded. The public event stays thin; providers obtain history through
-- the injected reader at the published watermark.
receive({
  kind = "conversation.provider.invoke.request",
  conversation_id = "replayed",
  provider = "chatgpt",
})
eq(last_body().kind, "conversation.provider.invoke.rejected")
eq(last_body().code, "invalid_provider_invoke_request")
receive({
  kind = "conversation.provider.invoke.request",
  request_id = "provider-missing-conversation",
  conversation_id = "missing",
  provider = "chatgpt",
})
eq(last_body().kind, "conversation.provider.invoke.rejected")
eq(last_body().code, "conversation_not_found")

local invoke_watermark = reader:watermark("replayed")
local empty_tools = json.decode("[]")
local schema_with_empty_arrays = json.decode([[{
  "type":"object",
  "required":[],
  "properties":{"tags":{"type":"array","prefixItems":[]}}
}]])
receive({
  kind = "conversation.provider.invoke.request",
  request_id = "provider-1",
  conversation_id = "replayed",
  provider = "chatgpt",
  model = "gpt-test",
  reasoning_effort = "high",
  notice_id = "notice-relay-test",
  epoch_id = "epoch-relay-test",
  provider_options = { service_tier = "fast", nested = { retained = true } },
  tools = empty_tools,
  output_schema = schema_with_empty_arrays,
  tool_specs = { { name = "write_output", description = "private draft", parameters = schema_with_empty_arrays, execution = { kind = "routed" }, owner = "mag-runtime" } },
  system = "must not leak",
  messages = { { role = "user", content = "must not leak" } },
})
local invoke = last_body()
eq(invoke.kind, "conversation.provider.invoke")
eq(invoke.request_id, "provider-1")
eq(invoke.conversation_id, "replayed")
eq(invoke.provider, "chatgpt")
eq(invoke.watermark, invoke_watermark, "invoke captures the folded manager watermark")
eq(invoke.model, "gpt-test")
eq(invoke.reasoning_effort, "high")
eq(invoke.notice_id, "notice-relay-test", "relay preserves notice correlation for actual lowering")
eq(invoke.epoch_id, "epoch-relay-test", "relay preserves canonical notice epoch")
eq(invoke.provider_options.service_tier, "fast")
eq(invoke.provider_options.nested.retained, true,
  "manager relay preserves opaque nested provider options")
assert(json.is_array(invoke.tools) and #invoke.tools == 0,
  "manager relay preserves an empty tools array")
assert(json.is_array(invoke.output_schema.required), "generic schema relay remains available")
assert(json.is_array(invoke.tool_specs[1].parameters.required),
  "manager relay preserves nested empty schema arrays")
assert(json.is_array(invoke.tool_specs[1].parameters.properties.tags.prefixItems),
  "manager relay preserves deeply nested empty schema arrays")
eq(invoke.system, nil, "system is canonical conversation content, not invoke payload")
eq(invoke.messages, nil, "full history never enters the manager/provider protocol")
eq(actor._internals.active_invocations()["provider-1"].conversation_id, "replayed")

receive({
  kind = "conversation.provider.invoke.request",
  request_id = "provider-1",
  conversation_id = "replayed",
  provider = "chatgpt",
})
eq(last_body().kind, "conversation.provider.invoke.rejected")
eq(last_body().code, "provider_request_id_conflict")
eq(actor._internals.active_invocations()["provider-1"].provider, "chatgpt",
  "duplicate invoke cannot replace active correlation")

receive({
  kind = "conversation.provider.event.reported",
  request_id = "provider-1",
  provider = "other",
  event = "text_delta",
  text = "wrong",
})
eq(last_body().kind, "conversation.provider.event.rejected")
eq(last_body().code, "provider_request_mismatch")
eq(actor._internals.active_invocations()["provider-1"].provider, "chatgpt",
  "mismatched events cannot settle correlation")

receive({
  kind = "conversation.provider.event.reported",
  request_id = "provider-1",
  provider = "chatgpt",
  event = "text_delta",
  text = "hello",
  provider_detail = { opaque = true },
  messages = { { role = "user", content = "must not relay" } },
})
local provider_event = last_body()
eq(provider_event.kind, "conversation.provider.event")
eq(provider_event.conversation_id, "replayed", "manager restores correlated conversation identity")
eq(provider_event.text, "hello")
eq(provider_event.provider_detail.opaque, true, "generic provider event detail is preserved")
eq(provider_event.messages, nil, "provider event reports cannot smuggle full history")
eq(actor._internals.active_invocations()["provider-1"].provider, "chatgpt")

receive({ kind = "conversation.provider.event.reported", request_id = "provider-1",
  provider = "chatgpt", event = "usage", model = "gpt-test",
  latest_response_usage = { kind = "completed_response", total_tokens = 55 } })
eq(reader:conversation("replayed").response_usage.latest_response_usage.total_tokens, 55,
  "successful native round is recorded before operation settlement")
receive({ kind = "conversation.provider.event.reported", request_id = "stale-request",
  provider = "chatgpt", event = "usage", model = "gpt-test",
  latest_response_usage = { kind = "completed_response", total_tokens = 999 } })
eq(reader:conversation("replayed").response_usage.latest_response_usage.total_tokens, 55,
  "stale request cannot become canonical occupancy")
receive({
  kind = "conversation.provider.event.reported",
  request_id = "provider-1",
  provider = "chatgpt",
  event = "failed",
  result = { text = "hello" },
})
eq(last_body().kind, "conversation.provider.event")
eq(reader:conversation("replayed").response_usage.latest_response_usage.total_tokens, 55,
  "later failure preserves recorded native measurement")
eq(actor._internals.active_invocations()["provider-1"], nil,
  "terminal provider event releases correlation")

receive({
  kind = "conversation.provider.invoke.request",
  request_id = "provider-2",
  conversation_id = "replayed",
  provider = "chatgpt",
})
eq(last_body().kind, "conversation.provider.invoke")
receive({
  kind = "conversation.provider.cancel.request",
  request_id = "provider-2",
  provider = "chatgpt",
})
eq(last_body().kind, "conversation.provider.cancel")
eq(last_body().conversation_id, "replayed")
eq(actor._internals.active_invocations()["provider-2"], nil,
  "cancel releases correlation")

-- Keep a large structured record in the retained prefix. The
-- retained content must not appear in any rewind publication.
local large_record = { value = string.rep("z", 2 * 1024 * 1024) }
append_fact("retained-start", "message_started", { message_id = "retained", role = "system" })
append_fact("retained-body", "content_chunk_appended", {
  message_id = "retained", chunk = { kind = "structured", data = large_record },
})
append_fact("retained-end", "message_completed", { message_id = "retained" })
append_fact("edit-start", "message_started", { message_id = "edit", role = "user" })
append_fact("edit-body", "content_chunk_appended", {
  message_id = "edit", chunk = { kind = "text", data = "edit me" },
})
append_fact("edit-end", "message_completed", { message_id = "edit" })

-- Rewind is a correlated manager command. Only its canonical committed fact is
-- persisted; the marker names its sequence and stale heads reject.
local before_rewind = actor._internals.get("replayed")
local rewind_target = before_rewind.messages[#before_rewind.messages].history_id
local rewind_head = before_rewind.history_head
receive({
  kind = "conversation.rewind.request",
  request_id = "rewind-1",
  conversation_id = "replayed",
  message_id = "edit",
  expected_head = rewind_head,
})
eq(last_body().kind, "conversation.rewind.committed", last_body().code or "rewind commits")
local rewind_delta = body_at(#emitted - 1)
eq(rewind_delta.kind, "conversation.projection.delta")
eq(rewind_delta.change.kind, "rewind_committed")
for i = #emitted - 2, #emitted do
  assert(#emitted[i] < 1024, "rewind publication contains history")
end
eq(rewind_delta.change.projection, nil)
eq(rewind_delta.change.context, nil)
local after = reader:conversation("replayed")
eq(after.pending_edit.text, "edit me")
eq(after.messages[#after.messages].content.value, large_record.value)
local rewind_fact = body_at(#emitted - 2)
eq(rewind_fact.kind, "conversation.fact.recorded")
eq(rewind_fact.event.kind, "rewind_committed")
local equal = require("libs.conversation-manager.domain").equal
assert(equal(rewind_fact.event.target_history_id, rewind_target))
eq(rewind_fact.event.message_id, nil, "durable fact format remains unchanged")
receive({ kind = "conversation.rewind.request", request_id = "rewind-1",
  conversation_id = "replayed", message_id = "edit", expected_head = rewind_head })
eq(last_body().duplicate, true)
eq(last_body().sequence, rewind_delta.sequence)
receive({ kind = "conversation.rewind.request", request_id = "rewind-1",
  conversation_id = "replayed", message_id = "missing", expected_head = rewind_head })
eq(last_body().code, "event_id_conflict")
receive({ kind = "conversation.rewind.request", request_id = "bad-target",
  conversation_id = "replayed", message_id = "missing", expected_head = rewind_head })
eq(last_body().code, "invalid_rewind_target")
receive({
  kind = "conversation.rewind.request",
  request_id = "rewind-stale",
  conversation_id = "replayed",
  message_id = "edit",
  expected_head = rewind_head,
})
eq(last_body().kind, "conversation.rewind.rejected")
eq(last_body().code, "stale_rewind_target")

receive({
  kind = "conversation.provider.invoke.request",
  request_id = "provider-3",
  conversation_id = "replayed",
  provider = "chatgpt",
})
receive({ kind = "sessions.session_end", session_id = "session-2", producer_id = "fixture-producer" }, "sessions")
eq(actor._internals.active_invocations()["provider-3"], nil,
  "session end releases every active provider correlation")

-- Usage values remain provider-owned; the manager owns only exact-ID routing.
receive({ kind = "conversation.usage.expose",
  usage_ids = { "chatgpt/subscription" } }, "chatgpt")
eq(last_body().kind, "conversation.usage.exposed")
receive({ kind = "conversation.usage.expose",
  usage_ids = { "chatgpt/subscription" } }, "other")
eq(last_body().kind, "conversation.usage.exposure.rejected")
eq(last_body().code, "usage_id_namespace_mismatch")
receive({ kind = "conversation.usage.expose",
  usage_ids = { "chatgpt/subscription" } }, "chatgpt-second")
eq(last_body().kind, "conversation.usage.exposure.rejected")

receive({ kind = "conversation.usage.query", request_id = "usage-unavailable",
  usage_ids = { "missing/value" } }, "chat-surface")
eq(last_body().kind, "conversation.usage.query.unavailable")
eq(last_body().usage_ids[1], "missing/value")
eq(last_body().reason, "usage_id_not_exposed")

receive({ kind = "conversation.usage.query", request_id = "usage-query",
  usage_ids = { "chatgpt/subscription" } }, "chat-surface")
eq(last_body().kind, "conversation.usage.query.forwarded")
eq(last_body().owner, "chatgpt")
eq(last_body().requester, "chat-surface")
receive({ kind = "conversation.usage.snapshot.reported", request_id = "usage-query",
  values = { { usage_id = "chatgpt/subscription",
    usage = { kind = "subscription", windows = {} } } } }, "chatgpt")
eq(last_body().kind, "conversation.usage.snapshot")
eq(last_body().requester, "chat-surface")
eq(last_body().values[1].usage.kind, "subscription")

receive({ kind = "conversation.usage.expose",
  usage_ids = { "chatgpt/other" } }, "chatgpt")
eq(last_body().kind, "conversation.usage.exposed")
receive({ kind = "conversation.usage.query", request_id = "usage-exact",
  usage_ids = { "chatgpt/subscription" } }, "chat-surface")
eq(last_body().kind, "conversation.usage.query.forwarded")
receive({ kind = "conversation.usage.snapshot.reported", request_id = "usage-exact",
  values = { { usage_id = "chatgpt/other", usage = { kind = "free" } } } }, "chatgpt")
eq(last_body().kind, "conversation.usage.publish.rejected")
eq(last_body().code, "usage_snapshot_id_mismatch")

receive({ kind = "conversation.usage.subscribe", subscription_id = "usage-status",
  usage_ids = { "openrouter/session-total" } }, "chat-surface")
local before_late_exposure = #emitted
receive({ kind = "conversation.usage.expose",
  usage_ids = { "openrouter/session-total" } }, "openrouter")
eq(body_at(before_late_exposure + 1).kind, "conversation.usage.exposed")
eq(last_body().kind, "conversation.usage.subscribe.forwarded")
eq(last_body().subscription_id, "usage-status")
receive({ kind = "conversation.usage.update.reported", subscription_id = "usage-status",
  values = { { usage_id = "openrouter/session-total",
    usage = { kind = "monetary", amount = "0.1", currency = "USD" } } } }, "openrouter")
eq(last_body().kind, "conversation.usage.update")
eq(last_body().values[1].usage.amount, "0.1")
receive({ kind = "conversation.usage.update.reported", subscription_id = "usage-status",
  values = {
    { usage_id = "openrouter/session-total", usage = { kind = "free" } },
    { usage_id = "openrouter/session-total", usage = { kind = "free" } },
  } }, "openrouter")
eq(last_body().kind, "conversation.usage.publish.rejected")
eq(last_body().code, "usage_update_mismatch")
receive({ kind = "conversation.usage.update.reported", subscription_id = "usage-status",
  values = { { usage_id = "openrouter/session-total",
    usage = { kind = "not-a-variant" } } } }, "openrouter")
eq(last_body().kind, "conversation.usage.publish.rejected")

-- Re-exposure after a process-level reconnect is idempotent and restores forwarding.
receive({ kind = "conversation.usage.expose",
  usage_ids = { "openrouter/session-total" } }, "openrouter")
eq(last_body().kind, "conversation.usage.exposed")
receive({ kind = "conversation.usage.subscribe", subscription_id = "usage-status",
  usage_ids = { "chatgpt/subscription" } }, "chat-surface")
eq(last_body().kind, "conversation.usage.subscribe.forwarded")
local before_session_usage_reroute = #emitted
receive({ kind = "sessions.session_start", session_id = "session-3", producer_id = "fixture-producer" }, "sessions")
eq(last_body().kind, "conversation.usage.subscribe.forwarded")
eq(last_body().subscription_id, "usage-status")
assert(#emitted > before_session_usage_reroute,
  "session start re-forwards live subscriptions without provider interpretation")

-- Both opening paths preserve the reset but defer subscription forwarding
-- (which triggers the provider's automatic native usage request).
for _, cold in ipairs({ true, false }) do
  local replay, forwarded = false, {}
  local opening = "usage-opening"
  local manager = runtime.build {
    resume_id = cold and opening or nil,
    now = function() return "t" end,
    replay_active = function() return replay end,
    emit = function(payload)
      local body = json.decode(payload).body
      if body.kind == "conversation.usage.subscribe.forwarded" then
        forwarded[#forwarded + 1] = body
      end
    end,
  }
  local function send(body, from) manager.receive_msg(envelope(body, from)) end
  local function expose(id)
    send({ kind = "conversation.usage.expose", usage_ids = { id } }, "mock")
  end
  local function subscribe(id)
    send({ kind = "conversation.usage.subscribe", subscription_id = "status", usage_ids = { id } }, "frontend")
  end
  local function create(id)
    send({ kind = "conversation.fact.append", fact = {
      kind = "created", event_id = id, conversation_id = id, provenance = {},
    } })
    assert(manager._internals.get(id))
  end
  if not cold then
    send({ kind = "sessions.session_start", session_id = "previous", producer_id = "fixture-producer" }, "sessions")
    create("previous-conversation")
  end
  expose("mock/subscription")
  subscribe("mock/subscription")
  eq(#forwarded, cold and 0 or 1, "only the live subscription forwards immediately")
  forwarded = {}
  send({ kind = "sessions.session_start", session_id = "resumed", producer_id = "fixture-producer", from_resume = true, resume_id = opening }, "sessions")
  eq(manager._internals.session_id(), "resumed", "session reset happens on start")
  eq(manager._internals.get("previous-conversation"), nil)
  subscribe("mock/late")
  expose("mock/late")
  local function marker(id)
    send({ kind = "sessions.resume_done", session_id = "resumed", producer_id = "fixture-producer", resume_id = id }, "sessions")
  end
  replay = true
  marker(opening)
  replay = false
  send({ kind = "sessions.replay.end", session_id = "resumed" }, "sessions")
  marker("previous-opening")
  eq(#forwarded, 0, "no provider refresh on replay, chunk boundary, stale marker, or new exposure")
  create("current-conversation")
  send({ kind = "sessions.session_start", session_id = "malformed", producer_id = "different-producer",
    from_resume = true, resume_id = "not-this-opening", request_id = false }, "sessions")
  eq(manager._internals.session_id(), "resumed", "malformed start cannot replace active session")
  assert(manager._internals.get("current-conversation"), "malformed start cannot clear conversation")
  eq(#forwarded, 0, "malformed start cannot release usage deferral")
  for _, mismatch in ipairs({ {request_id = "other"}, {session_id = "other"}, {producer_id = "other"},
      {before_activation = true} }) do
    for _, kind in ipairs({ "sessions.resume_done", "sessions.transition_failed" }) do
      local body = { kind = kind, session_id = "resumed", producer_id = "fixture-producer",
        resume_id = opening, operation = "resume" }
      for key, value in pairs(mismatch) do body[key] = value end
      send(body, "sessions")
    end
  end
  send({ kind = "sessions.session_end", session_id = "other", producer_id = "fixture-producer" }, "sessions")
  send({ kind = "sessions.session_end", session_id = "resumed", producer_id = "other" }, "sessions")
  assert(manager._internals.get("current-conversation"), "unrelated ends preserve the active conversation")
  eq(#forwarded, 0, "unrelated retirements cannot release usage deferral")
  marker(opening)
  marker(opening)
  eq(#forwarded, 1, "one automatic refresh for the subscription and provider")
  eq(forwarded[1].owner, "mock")
  eq(forwarded[1].subscription_id, "status")
  eq(table.concat(forwarded[1].usage_ids, ","), "mock/late,mock/subscription")
  assert(manager._internals.get("current-conversation"), "matching completion does not reset again")
  send({ kind = "sessions.session_end", session_id = "resumed", producer_id = "fixture-producer" }, "sessions")
  eq(manager._internals.get("current-conversation"), nil, "matching end clears the conversation")
end

-- A correlated failure keeps automatic usage blocked, even as providers
-- expose new IDs or the frontend subscribes again. Explicit queries are separate.
for _, cold in ipairs({ true, false }) do
  local forwarded, queried = {}, 0
  local manager = runtime.build {
    resume_id = cold and "opening" or nil,
    now = function() return "t" end,
    replay_active = function() return false end,
    emit = function(payload)
      local body = json.decode(payload).body
      if body.kind == "conversation.usage.subscribe.forwarded" then
        forwarded[#forwarded + 1] = body
      elseif body.kind == "conversation.usage.query.forwarded" then
        queried = queried + 1
      end
    end,
  }
  local function send(body, from) manager.receive_msg(envelope(body, from)) end
  local function subscribe(id)
    send({ kind = "conversation.usage.subscribe", subscription_id = "status", usage_ids = { id } }, "frontend")
  end
  local function expose(id)
    send({ kind = "conversation.usage.expose", usage_ids = { id } }, "mock")
  end
  if not cold then
    send({ kind = "sessions.session_start", session_id = "resumed", producer_id = "fixture-producer", from_resume = true, resume_id = "opening" }, "sessions")
  end
  send({ kind = "sessions.transition_failed", operation = "resume", session_id = "unavailable" }, "sessions")
  expose("mock/ready")
  subscribe("mock/ready")
  eq(#forwarded, 0, "a rejected replacement does not clear active deferral")
  subscribe("mock/late")
  send({ kind = "sessions.transition_failed", producer_id = "fixture-producer", operation = "resume", session_id = "resumed",
    resume_id = "opening" }, "sessions")
  eq(#forwarded, 0, "failure does not refresh")
  expose("mock/late")
  eq(#forwarded, 0, "late exposure after a failed opening does not refresh")
  send({ kind = "sessions.resume_done", session_id = "resumed", producer_id = "fixture-producer", resume_id = "opening" }, "sessions")
  eq(#forwarded, 0, "a stale completion cannot release automatic usage")
  subscribe("mock/ready")
  eq(#forwarded, 0, "a new subscription request after failure does not refresh")
  send({ kind = "conversation.usage.query", request_id = "explicit", usage_ids = { "mock/late" } }, "frontend")
  eq(queried, 1, "an explicit usage query still forwards")

  if cold then
    send({ kind = "sessions.session_start", session_id = "fresh", producer_id = "fixture-producer" }, "sessions")
  else
    send({ kind = "sessions.session_end", session_id = "resumed", producer_id = "fixture-producer" }, "sessions")
    subscribe("mock/late")
    eq(#forwarded, 0, "ending the failed session alone does not release automatic usage")
    send({ kind = "sessions.session_start", session_id = "replacement", producer_id = "fixture-producer", from_resume = true, resume_id = "next" }, "sessions")
    send({ kind = "sessions.transition_failed", operation = "resume", resume_id = "opening" }, "sessions")
    send({ kind = "sessions.resume_done", session_id = "resumed", producer_id = "fixture-producer", resume_id = "opening" }, "sessions")
    eq(#forwarded, 0, "replacement remains deferred until its own completion")
    send({ kind = "sessions.resume_done", session_id = "replacement", producer_id = "fixture-producer", resume_id = "next" }, "sessions")
    send({ kind = "sessions.resume_done", session_id = "replacement", producer_id = "fixture-producer", resume_id = "next" }, "sessions")
  end
  eq(#forwarded, 1, "takeover refreshes the retained subscription exactly once")
  eq(forwarded[1].owner, "mock")
  eq(forwarded[1].subscription_id, "status")
  eq(table.concat(forwarded[1].usage_ids, ","), "mock/late,mock/ready")
end

-- An oversized snapshot is rejected with advice chosen by the view that
-- failed: /compact reads the history view, so it is offered only for others.
do
  local sent = {}
  local limited = runtime.build({
    json = json,
    now = function() return "2026-08-05T00:00:00Z" end,
    emit = function(payload) sent[#sent + 1] = json.decode(payload).body end,
    try_emit = function(payload)
      if json.decode(payload).body.kind == "conversation.context.snapshot" then
        return nil, { code = "frame_too_large", message = "frame_too_large: synthetic" }
      end
      sent[#sent + 1] = json.decode(payload).body
      return true
    end,
    replay_active = function() return false end,
    service = require("libs.conversation-manager.service").new(),
  })
  local function deliver(body) limited.receive_msg(envelope(body, body.kind == "sessions.session_start" and "sessions" or nil)) end
  deliver({ kind = "sessions.session_start", session_id = "session-limited", producer_id = "fixture-producer" })
  deliver({ kind = "conversation.fact.append", fact = { event_id = "limited-create",
    conversation_id = "limited", kind = "created", provenance = { session = "session-limited", purpose = "lead" } } })
  local function rejected(view)
    deliver({ kind = "conversation.context.request", request_id = "limited-" .. tostring(view),
      conversation_id = "limited", view = view })
    local reply = sent[#sent]
    eq(reply.kind, "conversation.query.rejected")
    eq(reply.request_id, "limited-" .. tostring(view))
    eq(reply.conversation_id, "limited")
    eq(reply.code, "conversation_context_too_large")
    return reply.message
  end
  local compactable = "The conversation is too large to send. Try /compact or start a new session."
  eq(rejected("model"), compactable, "a failed model view still allows /compact")
  eq(rejected(nil), compactable, "a request without a view still allows /compact")
  eq(rejected("history"), "The conversation is too large to compact. Start a new session to continue.",
    "a failed history view rules out /compact")
end

-- Compare the actual wire publications against the old full projection, then
-- feed both forms through the reducer APIs (not just through the codec).
do
  local manager = require("libs.conversation-manager")
  local projection = require("libs.conversation-manager.projection")
  local codec = require("nefor.completed_text_projection")
  local chat = require("libs.chat.conversation_projection")
  local lead = require("libs.agentic-loop.conversation_projection")
  local domain_equal = manager.domain.equal
  local store = manager.new()
  local chat_full = chat.reduce(nil, { kind = "conversation.active.changed", conversation_id = "replayed" })
  local chat_compact = chat_full
  local lead_full, lead_compact = lead.new(), lead.new()
  for _, reducer in ipairs({ lead_full, lead_compact }) do
    assert(reducer:apply_delta({ conversation_id = "replayed", sequence = 0,
      change = { kind = "conversation_created" } }))
  end

  local function check(event_id, kind, fields, compact_expected)
    local wire = append_fact(event_id, kind, fields)
    local recorded_event = body_at(#emitted - 1).event
    local current = actor._internals.get("replayed")
    assert(store:apply_recorded(recorded_event))
    assert(store:peek("replayed").last_sequence == current.last_sequence)
    local expected = projection.change(store:peek("replayed"), recorded_event)
    expected = json.decode(json.encode(expected))
    assert((wire.change.completed_text_message ~= nil) == compact_expected, event_id)
    assert(domain_equal(codec.decode(wire.change), expected), event_id)
    if compact_expected then
      local compact = wire.change.completed_text_message
      assert(wire.change.message == nil and wire.change.context_messages == nil)
      assert(compact.text == nil and compact.content == nil and compact.display_text == nil)
      local reconstructed = codec.decode(wire.change)
      eq(compact.terminal.duration_ms, 42, event_id .. ": compact duration")
      eq(compact.terminal.finish_reason, "stop", event_id .. ": compact finish reason")
      eq(reconstructed.message.terminal.duration_ms, 42, event_id .. ": decoded duration")
      eq(reconstructed.message.terminal.finish_reason, "stop", event_id .. ": decoded finish reason")
      assert(reconstructed.message.chunks ~= reconstructed.context_messages[1].chunks)
    end
    local full = { kind = wire.kind, conversation_id = wire.conversation_id,
      sequence = wire.sequence, change = expected }
    local full_actions, compact_actions
    chat_full, full_actions = chat.reduce(chat_full, full)
    chat_compact, compact_actions = chat.reduce(chat_compact, wire)
    assert(domain_equal(chat_full, chat_compact) and domain_equal(full_actions, compact_actions), event_id)
    assert(lead_full:apply_delta(full))
    assert(lead_compact:apply_delta(wire))
    assert(domain_equal(lead_full:history(), lead_compact:history()), event_id)
  end

  -- A fresh conversation allows this fixture to exercise actual manager
  -- publications without depending on the preceding conversation's state.
  receive({ kind = "sessions.session_end", session_id = "session-2", producer_id = "fixture-producer" }, "sessions")
  receive({ kind = "sessions.session_start", session_id = "compact-tests", producer_id = "fixture-producer" }, "sessions")
  emitted = {}
  replaying = true
  local creation = { event_id = "replayed-create", conversation_id = "replayed",
    kind = "created", sequence = 1, provenance = { session = "compact-tests" } }
  receive({ kind = "conversation.fact.recorded", event = creation }, "recording-fixture")
  assert(store:apply_recorded(creation))
  replaying = false

  local text = { kind = "text", data = "\"quoted\" \\ slash\r\n\t 雪 👩🏽‍💻" }
  for _, case in ipairs({
    { id = "plain-assistant", role = "assistant", chunks = { text, { kind = "text", data = "" }, text }, compact = true },
    { id = "plain-user", role = "user", chunks = { text }, delivery_id = "delivery-✓", compact = true },
    { id = "plain-system", role = "system", chunks = { text }, compact = true },
    { id = "authored", role = "user", authored_prompt = "custom input", chunks = { text }, compact = false },
    { id = "reasoning", role = "assistant", chunks = { text, { kind = "reasoning", data = "" } }, compact = false },
    { id = "native", role = "assistant", chunks = { text, { kind = "native", data = { label = "citation" } } }, compact = false },
    { id = "structured", role = "assistant", chunks = { text, { kind = "structured", data = { value = "json" } } }, compact = false },
    { id = "interrupted", role = "assistant", chunks = { text }, interrupt = true, compact = false },
  }) do
    append_fact(case.id .. ":start", "message_started", { message_id = case.id, role = case.role,
      authored_prompt = case.authored_prompt, delivery_id = case.delivery_id })
    assert(store:apply_recorded(body_at(#emitted - 1).event))
    for i, chunk in ipairs(case.chunks) do
      append_fact(case.id .. ":" .. i, "content_chunk_appended", { message_id = case.id, chunk = chunk })
      assert(store:apply_recorded(body_at(#emitted - 1).event))
    end
    check(case.id .. ":end", case.interrupt and "message_interrupted" or "message_completed",
      { message_id = case.id, duration_ms = 42, finish_reason = "stop" }, case.compact)
  end

  local fixture = { kind = "message_completed", message = { id = "fixture", text = "custom" } }
  assert(codec.decode(fixture) == fixture and fixture.context_messages == nil)
end

-- A current turn's complete provider/model pair owns effort, including its
-- absence. A legacy turn with no actionable pair cannot establish a selection.
for _, opening in ipairs({ 'framed', 'cold' }) do
  for _, actionable in ipairs({ false, true }) do
    local cold = opening == 'cold'
    local in_replay, reply = false, nil
    local restored = runtime.build {
      read_imported = cold, resume_id = opening,
      now = function() return "at" end, check_frame = function() return true end,
      replay_active = function() return in_replay end,
      emit = function(payload) reply = json.decode(payload).body end,
    }
    local function activate()
      restored.receive_msg(envelope({ kind = 'sessions.session_start', session_id = 'generation',
        producer_id = 'fixture-producer', resume_id = opening, from_resume = true,
        from_import = cold or nil }, 'sessions'))
    end
    if not cold then activate(); in_replay = true end
    for sequence, fact in ipairs({
      { kind = 'created', provenance = {
        surface = 'lead', provider = 'prior', model = 'prior-model', reasoning_effort = 'low',
      } },
      { kind = 'active_selected' },
      { kind = 'turn_started', turn_id = 'turn', run_id = 'run',
        provenance = actionable and { provider = 'later', model = 'later-model' } or nil },
    }) do
      fact.sequence, fact.event_id, fact.conversation_id = sequence, 'evt-' .. sequence, 'lead'
      local row = envelope({ kind = 'conversation.fact.recorded', session_id = 'generation', event = fact },
        'conversation-manager')
      row.origin, row.historical = 'step', cold or nil
      restored.receive_msg(row)
    end
    in_replay = false
    if cold then activate() end
    restored.receive_msg(envelope({ kind = 'conversation.context.request', request_id = 'generation',
      scope = 'active_lead', view = 'model', provider = 'boot', model = 'boot-model' }))
    eq(reply.kind, 'conversation.context.snapshot', opening)
    eq(reply.found, true, opening)
    if actionable then
      eq(reply.last_generation.provider, 'later', opening)
      eq(reply.last_generation.model, 'later-model', opening)
      eq(reply.last_generation.reasoning_effort, nil, opening)
    else
      eq(reply.last_generation, nil, opening)
    end
  end
end
