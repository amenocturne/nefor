-- Engine-side producer contract: a replaceable opaque adapter, not a MAG fake.
local old_engine, old_log = nefor.engine, nefor.log
nefor.log = { error = function() end, warn = function() end }
local sent, delivered = {}, {}
nefor.engine = { now = function() return "t" end,
  send = function(payload) sent[#sent + 1] = nefor.json.decode(payload).body end }
local supported, refuse, lowered_prefix, lowered_tail = true, nil, nil, nil
local translator = {
  kinds = { compaction_result = "p.compaction.result", completion_event = "p.completion.event",
    models_list_requested = "p.models.list_requested", models_listed = "p.models.listed",
    model_set = "p.model.set", models_list_failed = "p.models.list_failed" },
  compaction_capability = function()
    return supported and { kind = "supported" } or { kind = "unsupported", reason = "not by this one" }
  end,
  compact_context = function(input)
    lowered_prefix = input.context.messages[1].content
    lowered_tail = input.context.tail_messages
    return { kind = "p.compaction.request", request_id = input.request.request_id,
      conversation_id = input.request.conversation_id, model = input.request.model, messages = input.context.messages }
  end,
  compaction_checkpoint = function(body, request)
    return { provider = "p", model = request.model, format = "alternate.scalar.v1", artifact = body.model_context_artifact }
  end,
  cancel_compaction = function(id) return { kind = "p.compaction.cancel", request_id = id } end,
  outbound = function(env) return env.body end,
  inbound = function() return nil end,
  complete = function(request, context) return { request_id = request.request_id, messages = context.messages } end,
}
package.preload["operation-test-adapter"] = function() return { translator = function() return translator end } end
local context = { messages = {}, watermark = 7, history_id = "m1" }
local accepted, lookups = {}, 0
local function new_spec()
  local target = require("libs.compositors.translated-provider").spawn_spec("p", {"unused"}, {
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
  function target.send(value)
    local body = value.body
    delivered[#delivered + 1] = body
    if refuse and body.kind == refuse then return nil, { code = "writer_closed", message = "closed" } end
    return true
  end
  return target
end
local spec = new_spec()
local serial = 7
local function pending(id, frozen)
  serial = serial + 1
  local request = { request_id = id, conversation_id = "c", provider = "p", model = "m", epoch_id = "epoch",
    history_id = "m1", context_watermark = serial - 1, history_cutoff = frozen and 2 or 1, trigger = "manual" }
  local binding = { status = "pending" }
  for k, v in pairs(request) do binding[k] = v end
  accepted[id] = { sequence = serial, input = { request = request,
    context = frozen or { messages = {{role = "user", content = "frozen prefix"}}, watermark = serial - 1 } } }
  return { from = "conversation-manager", body = { kind = "conversation.projection.delta", conversation_id = "c",
    sequence = serial,
    change = { kind = "context_compaction_pending", request_id = id, compaction = binding } } }
end
local function terminal(id)
  return { from = "p", body = { kind = "p.compaction.result", request_id = id, model = "m", model_context_artifact = "opaque scalar" } }
end
local frozen = { messages = {{role = "user", content = "frozen prefix"},
  { role = "assistant", content = "after checkpoint" }}, watermark = 7,
  compaction = { history_cutoff = 1, checkpoint = { artifact = "opaque prior checkpoint" } },
  tail_messages = {{ role = "assistant", content = "after checkpoint" }} }
local env = pending("r", frozen)
spec.to_plugin({env})
assert(lowered_prefix == "frozen prefix")
assert(lowered_tail and #lowered_tail == 1 and lowered_tail[1].content == "after checkpoint")
assert(lookups == 1 and #delivered == 1)
local wrong = terminal("r"); wrong.body.request_id = "wrong"
spec.from_plugin({wrong}); assert(#sent == 0)
spec.from_plugin({terminal("r"), terminal("r")})
assert(#sent == 1 and sent[1].kind == "conversation.context.compact.complete")
assert(sent[1].checkpoint.artifact == "opaque scalar" and sent[1].epoch_id == "epoch" and sent[1].history_id == "m1")
sent, delivered = {}, {}
env = pending("cancel")
spec.to_plugin({env}); assert(#delivered == 1 and lowered_tail == nil)
-- The conversation records the cancel; the actor only stops its process.
local function gave_up(id)
  return { from = "conversation-manager", body = { kind = "conversation.projection.delta", conversation_id = "c",
    sequence = 99, change = { kind = "context_compaction_failed", request_id = id } } }
end
spec.to_plugin({gave_up("another")})
assert(#sent == 0 and #delivered == 1)
spec.to_plugin({gave_up("cancel")})
assert(#sent == 0)
assert(#delivered == 2 and delivered[2].kind == "p.compaction.cancel" and delivered[2].request_id == "cancel")
spec.from_plugin({terminal("cancel")}); assert(#sent == 0, "late native success cannot resurrect cancelled work")
local unreadable = pending("unreadable")
accepted.unreadable.input = nil
accepted.unreadable.failure = { code = "compaction_prefix_incomplete", detail = { field = "history_cutoff" } }
spec.to_plugin({unreadable})
assert(#sent == 1 and #delivered == 2, "failed reconstruction settles without native dispatch")
assert(sent[1].kind == "conversation.context.compact.failed" and sent[1].request_id == "unreadable")
assert(sent[1].conversation_id == "c" and sent[1].epoch_id == "epoch" and sent[1].history_id == "m1")
assert(sent[1].provider == "p" and sent[1].model == "m")
assert(sent[1].error.code == "compaction_prefix_incomplete" and sent[1].error.detail.field == "history_cutoff")
sent, delivered = {}, {}
local function prepare(id, policy, target)
  (target or spec).to_plugin({{from = "mag", body = {kind = "conversation.compaction.prepare.request", request_id = id,
    provider = "p", model = "m", policy = policy}}})
end
prepare("disabled", {kind = "Disabled"})
assert(sent[1].outcome.kind == "Ready" and sent[1].outcome.capability.kind == "supported" and #delivered == 0)
supported = false
local plain = new_spec()
supported = true
prepare("unsupported", {kind = "Thresholds"}, plain)
assert(sent[2].outcome.error.code == "compaction_unsupported")
plain.to_plugin({pending("unsupported")})
assert(sent[3].kind == "conversation.context.compact.failed" and sent[3].error.code == "compaction_unsupported")
assert(#delivered == 0)
sent = {}
-- A list that fails while a model is being chosen still answers the node waiting for it.
translator.inbound = function(given) return given.body.kind == "choose" and { kind = "p.model.set", model = "n" } or nil end
prepare("offline", {kind = "Thresholds"})
spec.to_plugin({{from = "person", body = {kind = "choose"}}})
spec.from_plugin({{from = "p", body = {kind = "p.models.list_failed", message = "offline"}}})
assert(sent[1].request_id == "offline" and sent[1].outcome.error.code == "model_list_failed"
  and sent[1].outcome.error.message == "offline")
translator.inbound = function() return nil end
sent, delivered = {}, {}
prepare("a", {kind = "Thresholds"}); prepare("b", {kind = "Thresholds"})
assert(#delivered == 1 and #sent == 0, "share catalog work, never caller IDs")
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
assert(sent[#sent].latest_response_usage == nil and spec._internals.open_requests.native ~= nil)
spec.from_plugin({{from = "p", body = {kind = "p.completion.event", request_id = "native", event = "failed", error = {code = "later_round_failed"}}}})
assert(sent[#sent].event == "failed" and spec._internals.open_requests.native == nil)
-- Drive the provider's JSON-lines actor through ordered live rows.
local json_lines = require("libs.compositors.translated-provider").json_lines
local function row(origin, from, body, target)
  return { origin = origin, target = target,
    payload = nefor.json.encode({ type = "event", from = from, body = body }) }
end
translator.inbound = function(native_env)
  if native_env.body.kind == "test.operation" then return { kind = "test.native-operation" } end
end
local isolated = new_spec()
local record_write = isolated.send
local process = json_lines(isolated)
local function write_line(_, line)
  return record_write(nefor.json.decode(line))
end
process.child = { write = write_line }
local admission = pending("unrelated")
sent, delivered = {}, {}
process.receive_msg(row("step", admission.from, admission.body))
refuse = "test.native-operation"
process.receive_msg(row("step", "consumer", { kind = "test.operation" }))
assert(#sent == 0 and #delivered == 2 and delivered[2].kind == refuse)
isolated.from_plugin({terminal("unrelated")})
assert(#sent == 1 and sent[1].kind == "conversation.context.compact.complete" and sent[1].request_id == "unrelated")

sent, delivered, refuse = {}, {}, nil
isolated.to_plugin({pending("survivor")})
refuse = "p.compaction.request"
isolated.to_plugin({pending("refused")})
assert(#delivered == 2 and delivered[2].kind == refuse and delivered[2].request_id == "refused")
assert(#sent == 1 and sent[1].kind == "conversation.context.compact.failed")
assert(sent[1].request_id == "refused" and sent[1].error.code == "writer_closed")
isolated.from_plugin({terminal("refused"), terminal("survivor")})
assert(#sent == 2 and sent[2].kind == "conversation.context.compact.complete" and sent[2].request_id == "survivor")

sent, delivered, refuse = {}, {}, "p.compaction.cancel"
isolated.to_plugin({pending("closing")})
isolated.to_plugin({gave_up("closing")})
assert(#delivered == 2 and delivered[2].kind == refuse and delivered[2].request_id == "closing")
isolated.from_plugin({terminal("closing")})
assert(#sent == 0, "a refused stop changes nothing about the settled compaction")

sent, delivered, refuse = {}, {}, nil
isolated.to_plugin({pending("lost")})
isolated.process_lost("p")
assert(sent[1].kind == "conversation.context.compact.failed" and sent[1].request_id == "lost")
assert(sent[1].error.code == "provider_delivery_failed" and sent[1].error.outcome == "unknown")
isolated.process_lost("p")
isolated.from_plugin({terminal("lost")})
assert(#sent == 1 and #delivered == 1, "loss settles the request once")

nefor.engine, nefor.log = old_engine, old_log
print("provider_operation_test: all assertions passed")
