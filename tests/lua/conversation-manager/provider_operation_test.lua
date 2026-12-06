-- Engine-side producer contract: a replaceable opaque adapter, not a MAG fake.
local old_engine = nefor.engine
local sent, delivered = {}, {}
nefor.engine = { now = function() return "t" end,
  send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end }
local capability_failure, cleanup_failure, lowered_prefix, lowered_tail
local translator = {
  kinds = { chat_append = "p.chat.append", chat_error = "p.chat.error", turn_error = "p.turn.error",
    chat_compaction_commit = "p.chat.compaction.commit", completion_event = "p.completion.event",
    models_list_requested = "p.models.list_requested", models_listed = "p.models.listed" },
  compaction_capability = function(_, _, options)
    if capability_failure == "throw" then error("capability refused") end
    if capability_failure == "invalid" then return {} end
    return { kind = options and options.capability or "supported" }
  end,
  compact_context = function(input)
    lowered_prefix = input.context.messages[1].content
    lowered_tail = input.context.tail_messages
    input.context.messages[1].content = "adapter mutation"
    local chat_id = "temporary:" .. input.request.request_id
    return { chat_id = chat_id, create = { kind = "p.chat.create", chat_id = chat_id },
      compact = { kind = "p.chat.compact", chat_id = chat_id }, messages = {} }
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
    if cleanup_failure then error("cleanup refused") end
    return {{ kind = "p.chat.delete", chat_id = plan.chat_id }}
  end,
  cancel_compaction = function(plan) return {{ kind = "p.chat.cancel", chat_id = plan.chat_id }} end,
  deliver = function(body) delivered[#delivered + 1] = body end,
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
cleanup_failure = true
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
spec.to_plugin({env}); assert(#delivered == 2, "settled duplicate is inert")
cleanup_failure = false; sent, delivered = {}, {}
env = pending("cancel"); env.replay = true
spec.to_plugin({env}); assert(#delivered == 0)
env.replay = nil; spec.to_plugin({env}); assert(#delivered == 2 and lowered_tail == nil)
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
-- Capability exceptions/malformed contracts settle accepted operations, not just preparation.
for _, failure in ipairs({"throw", "invalid"}) do
  capability_failure = failure
  local before = #sent
  spec.to_plugin({pending("bad:" .. failure)})
  assert(#sent == before + 1 and sent[#sent].kind == "conversation.context.compact.failed")
  assert(sent[#sent].error.code == (failure == "throw" and "compaction_capability_failed" or "compaction_capability_invalid"))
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
-- Drive the wrapper through ordered NCP live dispatch and a real ready
-- handshake (which dispatches the same Step rows to a late attacher).
local ncp = require("core.ncp")
nefor.engine.plugins = function() return {"p"} end
nefor.engine.deliver = function() end
local function row(origin, from, body, target, historical)
  return { origin = origin, target = target, historical = historical,
    payload = nefor.json.encode({ type = "event", from = from, body = body }) }
end
for _, attaching in ipairs({ false, true }) do
  ncp._reset()
  sent, delivered = {}, {}
  local session_spec = new_spec()
  ncp._test_set_transforms("p", session_spec)
  local log = {}
  local function drain() ncp.dispatch(log, function() return true end) end
  local function ready()
    ncp.invoke_from_plugin("p", nefor.json.encode({ type = "system", from = "p",
      body = { kind = "ready", protocol_version = "0.1" } }))
  end
  drain()
  if not attaching then ready() end
  local pending_compaction = pending("session-bound")
  log[1] = row("step", pending_compaction.from, pending_compaction.body)
  local start = { kind = "sessions.session_start", session_id = "new-session", producer_id = "fixture-producer" }
  log[2] = row("step", "sessions", { kind = start.kind, session_id = "malformed",
    producer_id = "other", from_resume = true, resume_id = "malformed", request_id = false })
  log[3] = row("step", "sessions", start, "p")
  log[4] = row("step", "sessions", start, "other-peer")
  log[5] = row("engine", "sessions", start)
  log[6] = row("step", "sessions", start, nil, true)
  drain()
  if attaching then ready() end
  assert(#sent == 0 and #delivered == 2, "lookalike starts leave compaction in flight")
  log[7] = row("step", "sessions", start)
  drain()
  assert(#sent == 1 and sent[1].error.code == "compaction_session_changed")
  assert(#delivered == 4 and delivered[3].kind == "p.chat.cancel" and delivered[4].kind == "p.chat.delete")
  assert(#log == 7 and log[3].target == "p", "delivery does not filter or rewrite canonical rows")
  session_spec.from_plugin({terminal("session-bound")})
  assert(#sent == 1, "session reset cannot leave a compactor that later publishes success")
end
ncp._reset()
ncp._test_set_ready("p", true)
local log = {}
local send = nefor.engine.send
nefor.engine.send = function(payload)
  log[#log + 1] = { origin = "step", payload = payload }
  if nefor.json.decode(payload).body.kind ~= "ncp.delivery_failed" then send(payload) end
end
local function queue(origin, from, body)
  log[#log + 1] = { origin = origin, payload = nefor.json.encode({ type = "event", from = from, body = body }) }
end
local deliver, inbound = translator.deliver, translator.inbound
translator.inbound = function(native_env)
  if native_env.body.kind == "test.operation" then return { kind = "test.native-operation" } end
end
for _, case in ipairs({
  { code = "frame_too_large", phase = "admission", order = "rejected" },
  { code = "writer_closed", phase = "enqueue", order = "diagnostic-first" },
  { code = "writer_closed", phase = "enqueue", order = "fact-first" },
  { code = "unavailable", phase = "enqueue", order = "diagnostic-first" },
}) do
  local case_spec = new_spec()
  ncp._test_set_transforms("p", { to_plugin = case_spec.to_plugin })
  local id = case.code .. ":" .. case.order
  local admission = pending(id)
  sent, delivered = {}, {}
  translator.deliver = deliver
  queue("step", admission.from, admission.body)
  ncp.dispatch(log)
  assert(#delivered == 2, "temporary chat must be pending before operation failure")

  local fault, attempts = {}, {}
  nefor.engine.error_kind = function(err) if err == fault then return case.code end end
  translator.deliver = function(body)
    attempts[#attempts + 1] = body.kind
    if body.kind == "test.native-operation" or case.phase == "enqueue" then error(fault, 0) end
    deliver(body)
  end
  local function fact()
    queue("engine", "engine", { kind = "engine.plugin_transport_failed", plugin = "p", phase = "write",
      reason = { kind = "queue_overflow" } })
    return log[#log]
  end
  queue("step", "consumer", { kind = "test.operation" })
  local early_fact = case.order == "fact-first" and fact()
  ncp.dispatch(log)
  local diagnostic = log[#log]
  local body = nefor.json.decode(diagnostic.payload).body
  assert(body.kind == "ncp.delivery_failed" and body.phase == case.phase and body.extent == "unknown")
  assert(body.count == 1 and body.correlations[1].kind == "test.operation")

  if early_fact then
    case_spec.receive_msg(early_fact, false)
    assert(#sent == 2 and #attempts == 1, "Engine fact settles before the diagnostic")
  end
  case_spec.receive_msg(diagnostic, false)
  if case.order == "diagnostic-first" then
    assert(#sent == 2 and #attempts == 1, "closed-writer diagnostic settles before the Engine fact")
    case_spec.receive_msg(fact(), false)
  end
  ncp.dispatch(log)
  assert(attempts[1] == "test.native-operation")
  assert(sent[1].kind == "conversation.context.compact.failed" and sent[1].request_id == id)
  assert(sent[1].error.code == "provider_delivery_failed" and sent[1].error.outcome == "unknown")
  if case.phase == "admission" then
    assert(#sent == 1 and #attempts == 3 and attempts[2] == "p.chat.cancel" and attempts[3] == "p.chat.delete",
      "local rejection must release the temporary chat on the healthy writer")
  else
    assert(#attempts == 1, case.order .. " must not attempt cleanup writes")
    assert(#sent == 2 and sent[2].kind == "conversation.context.compact.cleanup_failed"
      and sent[2].resource_id == "temporary:" .. id)
  end
  local settled, writes = #sent, #attempts
  if case.phase == "enqueue" then case_spec.receive_msg(diagnostic, false) end
  queue("step", admission.from, admission.body)
  ncp.dispatch(log)
  case_spec.from_plugin({terminal(id)})
  assert(#sent == settled and #attempts == writes, "late or duplicate observations are inert")
end
translator.deliver, translator.inbound = deliver, inbound

nefor.engine = old_engine
print("provider_operation_test: all assertions passed")
