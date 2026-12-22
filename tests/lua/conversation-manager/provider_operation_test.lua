-- Engine-side producer contract: a replaceable opaque adapter, not a MAG fake.
local old_engine = nefor.engine
local sent, delivered = {}, {}
nefor.engine = { now = function() return "t" end,
  send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end }
local capability_failure, refuse, lowered_prefix, lowered_tail
local translator = {
  kinds = { chat_append = "p.chat.append", chat_error = "p.chat.error", turn_error = "p.turn.error",
    chat_compaction_commit = "p.chat.compaction.commit", completion_event = "p.completion.event",
    models_list_requested = "p.models.list_requested", models_listed = "p.models.listed" },
  compaction_capability = function(_, _, options)
    if capability_failure == "refused" then
      return nil, { code = "compaction_capability_failed", message = "capability refused" }
    end
    if capability_failure == "invalid" then return {} end
    return { kind = options and options.capability or "supported" }
  end,
  compact_context = function(input)
    lowered_prefix = input.context.messages[1].content
    lowered_tail = input.context.tail_messages
    input.context.messages[1].content = "adapter mutation"
    local chat_id = "temporary:" .. input.request.request_id
    return { chat_id = chat_id, create = { kind = "p.chat.create", chat_id = chat_id },
      restore = input.context.restore and { kind = "p.chat.restore", chat_id = chat_id },
      compact = { kind = "p.chat.compact", chat_id = chat_id }, messages = input.context.append or {} }
  end,
  compaction_outcome = function(_body, request)
    return { kind = "completed", request_id = request.request_id, conversation_id = request.conversation_id,
      checkpoint = { provider = "p", model = request.model, format = "alternate.scalar.v1", artifact = "opaque scalar" },
      compatibility = { provider = "p", model = request.model, format = "alternate.scalar.v1" } }
  end,
  checkpoint_compatible = function(cp, provider, model)
    return cp.provider == provider and cp.model == model and cp.format == "alternate.scalar.v1"
  end,
  cleanup_compaction = function(plan)
    return {{ kind = "p.chat.delete", chat_id = plan.chat_id }}
  end,
  cancel_compaction = function(plan) return {{ kind = "p.chat.cancel", chat_id = plan.chat_id }} end,
  deliver = function(body)
    delivered[#delivered + 1] = body
    if refuse and body.kind == refuse then return nil, { code = "writer_closed", message = "closed" } end
    return true
  end,
  publish = function(_, body) sent[#sent + 1] = body end,
  maybe_inject_static_token = function() end,
  outbound = function(env) return env.body end,
  inbound = function() return nil end,
  complete = function(request, context) return { request_id = request.request_id, messages = context.messages } end,
}
package.preload["operation-test-adapter"] = function() return { translator = function() return translator end } end
local context = { messages = {}, watermark = 7, history_id = {1} }
local accepted, lookups = {}, 0
local function new_spec()
  return require("libs.compositors.provider").spawn_spec("p", {"unused"}, {
    selected_provider = function() return "p" end,
    translator = require("operation-test-adapter").translator, conversations = {
      context = function() return context end,
      accepted_compaction = function(_, conversation_id, request_id, sequence)
        lookups = lookups + 1
        local entry = assert(accepted[request_id])
        assert(conversation_id == "c" and sequence == entry.sequence)
        return entry.input, entry.failure
      end,
    } })
end
local spec = new_spec()
local serial = 7
local function pending(id, frozen)
  serial = serial + 1
  local request = { request_id = id, conversation_id = "c", provider = "p", model = "m", epoch_id = "epoch",
    history_id = {1}, context_watermark = serial - 1, history_cutoff = frozen and 2 or 1, trigger = "manual" }
  local binding = { status = "pending" }
  for k, v in pairs(request) do binding[k] = v end
  accepted[id] = { sequence = serial, input = { request = request,
    context = frozen or { messages = {{role = "user", content = "frozen prefix"}}, watermark = serial - 1 } } }
  return { from = "conversation-manager", body = { kind = "conversation.projection.delta", conversation_id = "c",
    sequence = serial,
    change = { kind = "context_compaction_pending", request_id = id, compaction = binding } } }
end
local function terminal(id)
  return { from = "p", body = { kind = "p.chat.compaction.commit", request_id = id, chat_id = "temporary:" .. id } }
end
local frozen = { messages = {{role = "user", content = "frozen prefix"},
  { role = "assistant", content = "after checkpoint" }}, watermark = 7,
  compaction = { history_cutoff = 1, checkpoint = { artifact = "opaque prior checkpoint" } },
  tail_messages = {{ role = "assistant", content = "after checkpoint" }} }
local env = pending("r", frozen)
refuse = "p.chat.delete"
spec.to_plugin({env, env})
assert(lowered_prefix == "frozen prefix" and frozen.messages[1].content == "frozen prefix")
assert(lowered_tail and #lowered_tail == 1 and lowered_tail[1].content == "after checkpoint")
assert(lookups == 1 and #delivered == 2, "duplicate admission must not read or dispatch")
local wrong = terminal("r"); wrong.body.request_id = "wrong"
spec.from_plugin({wrong}); assert(#sent == 0)
spec.from_plugin({terminal("r"), terminal("r")})
assert(#sent == 2 and sent[1].kind == "conversation.context.compact.complete")
assert(sent[1].checkpoint.artifact == "opaque scalar" and sent[1].epoch_id == "epoch" and sent[1].history_id[1] == 1)
assert(sent[2].kind == "conversation.context.compact.cleanup_failed" and sent[2].resource_id == "temporary:r")
assert(sent[2].error.code == "writer_closed" and delivered[3].kind == "p.chat.delete")
spec.to_plugin({env}); assert(#delivered == 3, "settled duplicate is inert")
refuse = nil; sent, delivered = {}, {}
env = pending("cancel")
spec.to_plugin({env}); assert(#delivered == 2 and lowered_tail == nil)
spec.to_plugin({{from = "consumer", body = {kind = "conversation.context.compact.cancel", request_id = "cancel", conversation_id = "foreign"}}})
assert(#sent == 0 and #delivered == 2)
spec.to_plugin({{from = "consumer", body = {kind = "conversation.context.compact.cancel", request_id = "cancel", conversation_id = "c"}}})
assert(#sent == 1 and sent[1].error.code == "compaction_interrupted")
assert(#delivered == 4 and delivered[3].kind == "p.chat.cancel" and delivered[4].kind == "p.chat.delete")
spec.from_plugin({terminal("cancel")}); assert(#sent == 1, "late native success cannot resurrect cancelled work")
local missing = pending("missing")
accepted.missing.input = nil
spec.to_plugin({missing})
assert(#sent == 1 and #delivered == 4, "an absent accepted operation is inert")
local unreadable = pending("unreadable")
accepted.unreadable.input = nil
accepted.unreadable.failure = { code = "compaction_prefix_incomplete", detail = { field = "history_cutoff" } }
spec.to_plugin({unreadable, unreadable})
assert(#sent == 2 and #delivered == 4, "failed reconstruction settles without native dispatch")
assert(sent[2].kind == "conversation.context.compact.failed" and sent[2].request_id == "unreadable")
assert(sent[2].conversation_id == "c" and sent[2].epoch_id == "epoch" and sent[2].history_id[1] == 1)
assert(sent[2].provider == "p" and sent[2].model == "m")
assert(sent[2].error.code == "compaction_prefix_incomplete" and sent[2].error.detail.field == "history_cutoff")
spec.from_plugin({{from = "p", body = {kind = "p.turn.error", chat_id = "temporary:cancel", message = "interrupted"}}})
assert(#sent == 2, "an interrupted turn is not a delete failure")
spec.from_plugin({{from = "p", body = {kind = "p.chat.error", chat_id = "temporary:cancel", message = "delete failed"}}})
assert(#sent == 3 and sent[3].kind == "conversation.context.compact.cleanup_failed" and sent[3].resource_id == "temporary:cancel")
-- Capability failures/malformed contracts settle accepted operations, not just preparation.
for _, failure in ipairs({"refused", "invalid"}) do
  capability_failure = failure
  local before = #sent
  spec.to_plugin({pending("bad:" .. failure)})
  assert(#sent == before + 1 and sent[#sent].kind == "conversation.context.compact.failed")
  assert(sent[#sent].error.code == (failure == "refused" and "compaction_capability_failed" or "compaction_capability_invalid"))
  spec.to_plugin({{from = "mag", body = {kind = "conversation.compaction.prepare.request", request_id = "prep:" .. failure,
    provider = "p", model = "m", policy = {kind = "Disabled"}}}})
  assert(sent[#sent].request_id == "prep:" .. failure and sent[#sent].outcome.kind == "Error")
end
capability_failure = nil; sent, delivered = {}, {}
local function prepare(id, policy, options)
  spec.to_plugin({{from = "mag", body = {kind = "conversation.compaction.prepare.request", request_id = id,
    provider = "p", model = "m", policy = policy, provider_options = options}}})
end
prepare("disabled", {kind = "Disabled"}, {capability = "unknown"})
assert(sent[1].outcome.kind == "Ready" and sent[1].outcome.capability.kind == "unknown" and #delivered == 0)
prepare("unsupported", {kind = "Thresholds"}, {capability = "unsupported"})
assert(sent[2].outcome.error.code == "compaction_unsupported")
prepare("a", {kind = "Thresholds"}, {marker = "a"}); prepare("b", {kind = "Thresholds"}, {marker = "b"})
assert(#delivered == 1 and #sent == 2, "share catalog work, never caller IDs")
spec.from_plugin({{from = "p", body = {kind = "p.models.listed", models = {"m"}, context_windows = {m = 100}}}})
local seen = {}
for _, body in ipairs(sent) do if body.kind == "conversation.compaction.prepared" then seen[body.request_id] = body.outcome end end
assert(seen.a.kind == "Ready" and seen.b.kind == "Ready" and seen.a.regular_window == 100 and seen.b.regular_window == 100)
-- Successful response evidence is nonterminal and independent of occupancy/billing.
sent = {}
spec.to_plugin({{from = "conversation-manager", body = {kind = "conversation.provider.invoke", request_id = "native", provider = "p", approval_policy = "Default",
  conversation_id = "c", model = "m", watermark = 7}}})
spec.from_plugin({{from = "p", body = {kind = "p.completion.event", request_id = "native", event = "response_completed", provider = "p", model = "m"}}})
assert(sent[#sent].kind == "conversation.provider.event.reported" and sent[#sent].event == "response_completed")
assert(sent[#sent].latest_response_usage == nil and spec._internals.pending_requests().native ~= nil)
spec.from_plugin({{from = "p", body = {kind = "p.completion.event", request_id = "native", event = "failed", error = {code = "later_round_failed"}}}})
assert(sent[#sent].event == "failed" and spec._internals.pending_requests().native == nil)
-- Drive the provider's JSON-lines actor through ordered live rows.
local json_lines = require("libs.compositors.provider").json_lines
local old_log = nefor.log
nefor.log = { error = function() end }
local function row(origin, from, body, target, historical)
  return { origin = origin, target = target, historical = historical,
    payload = nefor.json.encode({ type = "event", from = from, body = body }) }
end
do
  sent, delivered = {}, {}
  local session_spec = new_spec()
  local process = json_lines(session_spec)
  local pending_compaction = pending("session-bound")
  local start = { kind = "sessions.session_start", session_id = "new-session", producer_id = "fixture-producer" }
  for _, entry in ipairs({
    row("step", pending_compaction.from, pending_compaction.body),
    row("step", "sessions", { kind = start.kind, session_id = "malformed",
      producer_id = "other", from_resume = true, resume_id = "malformed", request_id = false }),
    row("step", "sessions", start, "p"),
    row("step", "sessions", start, "other-peer"),
    row("engine", "sessions", start),
    row("step", "sessions", start, nil, true),
  }) do process.receive_msg(entry) end
  assert(#sent == 0 and #delivered == 2, "lookalike starts leave compaction in flight")
  process.receive_msg(row("step", "sessions", start))
  assert(#sent == 1 and sent[1].error.code == "compaction_session_changed")
  assert(#delivered == 4 and delivered[3].kind == "p.chat.cancel" and delivered[4].kind == "p.chat.delete")
  session_spec.from_plugin({terminal("session-bound")})
  assert(#sent == 1, "session reset cannot leave a compactor that later publishes success")
end
translator.inbound = function(native_env)
  if native_env.body.kind == "test.operation" then return { kind = "test.native-operation" } end
end
local isolated = new_spec()
local process = json_lines(isolated)
local admission = pending("unrelated")
sent, delivered = {}, {}
process.receive_msg(row("step", admission.from, admission.body))
refuse = "test.native-operation"
process.receive_msg(row("step", "consumer", { kind = "test.operation" }))
assert(#sent == 0 and #delivered == 3 and delivered[3].kind == refuse)
isolated.from_plugin({terminal("unrelated")})
assert(#sent == 1 and sent[1].kind == "conversation.context.compact.complete" and sent[1].request_id == "unrelated")
assert(#delivered == 4 and delivered[4].kind == "p.chat.delete")
isolated.from_plugin({{from = "p", body = { kind = "p.chat.deleted", chat_id = "temporary:unrelated" }}})

for _, step in ipairs({"create", "restore", "append", "compact", "cancel"}) do
  sent, delivered, refuse = {}, {}, "p.chat." .. step
  local setup = pending(step)
  if step == "restore" or step == "append" then
    accepted[step].input.context.restore = step == "restore"
    accepted[step].input.context.append = {{role = "user"}, {role = "assistant"}}
  end
  isolated.to_plugin({setup})
  if step == "cancel" then
    isolated.to_plugin({{from = "consumer", body = {kind = "conversation.context.compact.cancel",
      conversation_id = "c", request_id = step}}})
    assert(#sent == 2 and sent[1].error.code == "compaction_interrupted")
    assert(sent[2].kind == "conversation.context.compact.cleanup_failed" and sent[2].error.code == "writer_closed")
    assert(#delivered == 4 and delivered[3].kind == refuse)
  else
    assert(#sent == 1 and sent[1].error.code == "writer_closed" and sent[1].request_id == step)
    assert(#delivered == (step == "create" and 1 or 3))
    assert(delivered[step == "create" and 1 or 2].kind == refuse)
  end
  if step ~= "create" then
    assert(delivered[#delivered].kind == "p.chat.delete" and delivered[#delivered].chat_id == "temporary:" .. step)
    isolated.from_plugin({{from = "p", body = { kind = "p.chat.deleted", chat_id = "temporary:" .. step }}})
    assert(#sent == (step == "cancel" and 2 or 1), "delete receipt is private")
  end
end

sent, delivered, refuse = {}, {}, "p.chat.cancel"
local closing = new_spec()
closing.to_plugin({pending("closing")})
closing.to_plugin({{from = "consumer", body = {kind = "conversation.context.compact.cancel",
  conversation_id = "c", request_id = "closing"}}})
closing.on_process_observation { kind = "exit", peer = "p", outcome = { kind = "clean_exit" } }
assert(#sent == 2 and sent[2].error.code == "writer_closed", "loss must not repeat the refused cleanup")

sent, delivered, refuse = {}, {}, nil
isolated.to_plugin({pending("lost")})
isolated.on_process_observation { kind = "transport_error", peer = "p", phase = "write", reason = { kind = "write_io" } }
assert(sent[1].kind == "conversation.context.compact.failed" and sent[1].request_id == "lost")
assert(sent[1].error.code == "provider_delivery_failed" and sent[1].error.outcome == "unknown")
assert(sent[2].kind == "conversation.context.compact.cleanup_failed" and sent[2].resource_id == "temporary:lost")
isolated.on_process_observation { kind = "exit", peer = "p", outcome = { kind = "clean_exit" } }
isolated.from_plugin({terminal("lost")})
assert(#sent == 2 and #delivered == 2, "no cleanup writes or duplicate settlements after loss")

nefor.engine, nefor.log = old_engine, old_log
print("provider_operation_test: all assertions passed")
