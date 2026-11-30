local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local policy = require("nefor.compaction_policy")
local domain = manager.domain
local service = require("libs.conversation-manager.service").new()
local store, reader, events, serial = service:writer(), service:reader(), {}, 0
local function eq(a, b) assert(domain.equal(a, b), "values differ: " .. tostring(a) .. " / " .. tostring(b)) end
local function add(kind, fields, error_code)
  serial = serial + 1
  local fact = domain.copy(fields or {})
  fact.kind, fact.event_id, fact.conversation_id = kind, "b:" .. serial, "b"
  local before = domain.copy(store:owned("b"))
  local c, e, _, event = store:append(fact)
  if error_code then
    eq(c, nil); eq(e.code, error_code); eq(store:owned("b"), before)
  else
    assert(c, e and e.code); events[#events + 1] = event
  end
  return c, event
end
local function context(pair) return projection.context(store:owned("b"), pair or {provider="p", model="m"}) end
local function message(id, role, text)
  add("message_started", {message_id=id, role=role, authored_prompt=role=="user" and text or nil})
  add("content_chunk_appended", {message_id=id, chunk={kind="text",data=text}})
  add("message_completed", {message_id=id})
end
local function binding(id)
  local c = context()
  return {notice_id=id, message_id=id..":message", epoch_id=c.policy_state.epoch_id,
    provider="p",model="m",history_id=c.history_id,expected_watermark=c.watermark,
    milestone_percent=80,measured_percent=81,total_tokens=81,regular_window=100,text="usage notice"}
end
local function request(id, cutoff)
  local c = context()
  return {request_id=id,provider="p",model="m",epoch_id=c.policy_state.epoch_id,
    history_id=c.history_id,context_watermark=c.watermark,history_cutoff=cutoff,trigger="manual"}
end
local function terminal(op, success)
  local f = domain.copy(op)
  if success then
    f.checkpoint={provider="p",model="m",format="opaque.test",artifact={data="checkpoint"}}
    f.compatibility={provider="p",model="m",format="opaque.test"}
  else f.error={code="compaction_interrupted",message="cancelled"} end
  return f
end
add("created", {provenance={provider="p",model="m"}})
message("sys", "system", "rules")
message("user", "user", "first")
local thresholds = assert(policy.validate({soft_percent=60,step_percent=10,hard_percent=90}))
eq(policy.preflight(thresholds, context().policy_state, {kind="completed_response",total_tokens=59},100).kind,"Allow")
local decision = policy.preflight(thresholds,context().policy_state,{kind="completed_response",total_tokens=81},100)
eq(decision.notice_data.milestone_percent,80)
local c, appended = add("context_notice_appended", binding("n"))
eq(context().messages[3].role,"system"); eq(#c.messages,3)
eq(context().policy_state.notified_through,nil)
eq(context().policy_state.delivered_notice_id,nil)
add("context_notice_appended", binding("duplicate"), "notice_pending")
local evidence = {notice_id="n",epoch_id=context().policy_state.epoch_id,provider="p",model="m",
  request_id="normal-1",history_id=context().history_id,context_watermark=context().watermark}
add("context_notice_delivered", evidence, "notice_request_mismatch")
add("context_notice_included", evidence)
eq(context().policy_state.notified_through,80)
eq(context().policy_state.delivered_notice_id,nil)
-- A failed response has no delivery fact; retry binds the SAME notice/system message.
local retry = domain.copy(evidence); retry.request_id="normal-2"; retry.context_watermark=context().watermark
add("context_notice_included", retry)
local stale = domain.copy(retry); stale.request_id="not-included"
add("context_notice_delivered", stale, "notice_request_mismatch")
stale=domain.copy(retry); stale.model="other"
add("context_notice_delivered", stale, "stale_notice_binding")
stale=domain.copy(retry); stale.epoch_id="past"
add("context_notice_delivered", stale, "stale_notice_binding")
-- Delivery is separate from measurement: a successful response without usage grants it.
add("context_notice_delivered", retry)
eq(context().policy_state.delivered_notice_id,"n")
local eligible = assert(policy.self_eligibility(thresholds,context().policy_state,
  {kind="supported",provider="p",model="m",history_id=context().history_id}))
eq(eligible.kind,"Allowed")
eq(context().latest_response_usage,nil)
eq(context().policy_state.outstanding_notice,nil)
eq(#context().messages,3)
eq(policy.preflight(thresholds,context().policy_state,{kind="completed_response",total_tokens=81},100).kind,"Allow")
add("response_usage_recorded", {provider="p",model="m",request_id="normal-2",
  latest_response_usage={kind="completed_response",total_tokens=81}})
eq(context().latest_response_usage.total_tokens,81)
eq(context({provider="p",model="other"}).latest_response_usage,nil)
local op=request("cancel-me",3)
add("context_compaction_requested",op)
add("context_compaction_requested", request("exclusive",3), "compaction_pending")
local cancelled_sequence = events[#events].sequence
op.provider="wrong"
add("context_compaction_completed",terminal(op,true),"stale_compaction_binding")
op.provider="p"
add("context_compaction_failed",terminal(op,false))
eq(context().policy_state.delivered_notice_id,"n")
eq(context().latest_response_usage.total_tokens,81)
add("context_compaction_completed",terminal(op,true),"compaction_request_terminal")
-- Whole assistant exchange is excluded by the self prefix. A cutoff inside it is rejected.
add("message_started",{message_id="batch",role="assistant"})
add("tool_exchange_started",{message_id="batch",exchange_id="x"})
add("tool_call_completed",{exchange_id="x",call={id="self",name="self_compact",arguments={}}})
add("message_completed",{message_id="batch"})
add("context_compaction_requested",request("unsafe",4),"unsafe_history_cutoff")
local self=request("safe",3); self.trigger="self"; self.tool_call_id="self"
add("context_compaction_requested",self)
local self_sequence = events[#events].sequence
local input = assert(reader:accepted_compaction("b", "safe", self_sequence))
eq(#input.context.messages,3); eq(input.context.history_length,3)
add("context_compaction_completed",terminal(self,true))
eq(context().policy_state.epoch_id,"safe")
eq(context().policy_state.delivered_notice_id,nil)
eq(context().latest_response_usage,nil)
add("tool_result_recorded",{exchange_id="x",result={status="compacted"}})
add("message_started",{message_id="result",role="tool",tool_call_id="self"})
add("message_completed",{message_id="result"})
eq(#context().messages,5); eq(#context().tail_messages,2)
eq(context().tail_messages[1].tool_calls[1].id,context().tail_messages[2].tool_call_id)
eq(reader:accepted_compaction("b", "safe", self_sequence), input)
local cancelled = assert(reader:accepted_compaction("b", "cancel-me", cancelled_sequence))
eq(#cancelled.context.messages, 3); eq(cancelled.context.tail_messages, nil)
add("context_notice_delivered",retry,"stale_notice_binding")
local exact=request("exact",5)
add("context_compaction_requested",exact)
local outcome=terminal(exact,true)
outcome.optional_usage={kind="completed_response",total_tokens=7}
add("context_compaction_completed",outcome)
eq(context().latest_response_usage.total_tokens,7)
local later=request("short",2)
add("context_compaction_requested",later)
local prefix=assert(reader:accepted_compaction("b", "short", events[#events].sequence)).context
eq(prefix.compaction, nil) -- A later checkpoint cannot restore into a shorter prefix.
eq(prefix.tail_messages, nil)
add("context_compaction_failed",terminal(later,false))
local resumed=manager.new()
for _, event in ipairs(events) do assert(resumed:apply_recorded(domain.copy(event))) end
eq(projection.context(resumed:peek("b")),context(nil))
-- Rewind removes the notice and checkpoint on the abandoned branch, not their stored facts.
local head=domain.copy(store:owned("b").head)
local target=domain.copy(store:owned("b").messages[2].history_id)
add("rewind_committed",{target_history_id=target,expected_head=head})
eq(context().policy_state.epoch_id,"b:1"); eq(context().policy_state.delivered_notice_id,nil)
eq(context().compaction,nil)
eq(#store:owned("b").messages,5)
add("context_notice_included",retry,"stale_notice_binding")
message("new","user","new branch")
local replacement=binding("replacement")
add("context_notice_appended",replacement)
eq(context().policy_state.outstanding_notice.notice_id,"replacement")
-- The live consumer facet acknowledges each accepted command. Resume never restarts pending work.
local runtime = require("libs.conversation-manager.runtime")
local live_service = require("libs.conversation-manager.service").new()
local emitted, replaying = {}, false
local actor = runtime.build({service=live_service,json=nefor.json,now=function() return "t" end,
  emit=function(payload) emitted[#emitted+1]=nefor.json.decode(payload).body end,
  replay_active=function() return replaying end})
local function receive(body)
  actor.receive_msg({payload=nefor.json.encode({from="conversation-manager",body=body})})
end
receive({kind="conversation.fact.append",fact={kind="created",event_id="live",conversation_id="live",provenance={provider="p",model="m"}}})
local facet=actor.compaction
local live=assert(facet.read({conversation_id="live",provider="p",model="m"}))
local receipt=assert(facet.append_notice({conversation_id="live",expected_watermark=live.watermark,
  notice_data={milestone_percent=80,measured_percent=81,total_tokens=81,regular_window=100},text="notice"}))
eq(receipt.kind,"Accepted")
local included=assert(facet.bind_notice({notice_id=receipt.notice_id,epoch_id=receipt.epoch_id,
  provider="p",model="m",request_id="live-response",context_watermark=receipt.watermark}))
eq(included.kind,"Accepted")
assert(facet.acknowledge_notice({notice_id=receipt.notice_id,epoch_id=receipt.epoch_id,
  provider="p",model="m",request_id="live-response",context_watermark=receipt.watermark}))
live=assert(facet.read({conversation_id="live",provider="p",model="m"}))
eq(live.policy_state.delivered_notice_id,receipt.notice_id)
local pending={conversation_id="live",request_id="pending",provider="p",model="m",epoch_id=receipt.epoch_id,
  history_id=live.history_id,context_watermark=live.watermark,history_cutoff=1,trigger="manual"}
assert(facet.request_compaction(pending))
local recorded
for _, body in ipairs(emitted) do
  if body.kind=="conversation.fact.recorded" and body.event.kind=="context_compaction_requested" then recorded=body.event end
end
assert(recorded)
receive({kind="conversation.provider.invoke.request",conversation_id="live",request_id="blocked",provider="p",model="m"})
eq(emitted[#emitted].code,"compaction_pending")
local all={}
for _, body in ipairs(emitted) do if body.kind=="conversation.fact.recorded" then all[#all+1]=body.event end end
live_service:writer():reset(); replaying=true; emitted={}
for _, event in ipairs(all) do receive({kind="conversation.fact.recorded",event=event}) end
for _, body in ipairs(emitted) do
  assert(body.kind~="conversation.provider.invoke")
  assert(not (body.change and body.change.kind=="context_compaction_pending"),"replay must not schedule a pending operation")
end
replaying=false
local recovered=assert(facet.read({conversation_id="live",provider="p",model="m"}))
eq(recovered.pending_compaction.request_id,"pending")
assert(facet.cancel_compaction({conversation_id="live",request_id="pending",reason="explicit resume recovery"}))
eq(facet.read({conversation_id="live",provider="p",model="m"}).pending_compaction,nil)
local duplicate,e=facet.cancel_compaction({conversation_id="live",request_id="pending"})
eq(duplicate,nil);eq(e.code,"compaction_request_not_pending")
eq(facet.read({conversation_id="live",provider="p",model="m"}).policy_state.delivered_notice_id,receipt.notice_id)
-- Native completion rejection closes canonical pending as failure, not success.
live=assert(facet.read({conversation_id="live",provider="p",model="m"}))
local rejected={conversation_id="live",request_id="reject-native",provider="p",model="m",
  epoch_id=live.policy_state.epoch_id,history_id=live.history_id,context_watermark=live.watermark,
  history_cutoff=1,trigger="manual"}
assert(facet.request_compaction(rejected))
local completion=terminal(rejected,true)
completion.kind="conversation.context.compact.complete"
completion.optional_usage={kind="completed_response",total_tokens=-1}
local wrong=domain.copy(completion); wrong.model="wrong"
receive(wrong)
eq(facet.read({conversation_id="live",provider="p",model="m"}).pending_compaction.request_id,"reject-native")
receive(completion)
local settled=assert(facet.read({conversation_id="live",provider="p",model="m"}))
eq(settled.pending_compaction,nil)
eq(settled.policy_state.epoch_id,live.policy_state.epoch_id)
eq(settled.policy_state.delivered_notice_id,receipt.notice_id)
local failed
for _, body in ipairs(emitted) do
  if body.kind=="conversation.projection.delta" and body.change.kind=="context_compaction_failed" then
    failed=body.change
  end
end
assert(failed); eq(failed.compaction.error.code,"compaction_commit_rejected")
eq(failed.compaction.error.message,"invalid_response_usage")
receive(completion) -- late duplicate cannot advance epoch or reopen pending
local late=assert(facet.read({conversation_id="live",provider="p",model="m"}))
eq(late.pending_compaction,nil); eq(late.policy_state.epoch_id,live.policy_state.epoch_id)
print("conversation_manager_compaction_test: all assertions passed")

-- Capture the actual ChatGPT plugin stdin frames, not a re-encoding of the
-- translator plan. No provider process or credentials are needed.
local adapter = require("chatgpt-provider")
local compositor = require("libs.compositors.provider")
local json = nefor.json
local provider, model = "chatgpt", "gpt-test"
local native, published = {}, {}
local old_engine = nefor.engine
nefor.engine = {
  now = function() return "t" end,
  deliver = function(peer, payload)
    eq(peer, provider)
    native[#native + 1] = payload
  end,
  send = function(payload) published[#published + 1] = json.decode(payload).body end,
}

-- Before the refactor, projection.change put this acceptance-time history
-- view on the bus and the compositor sliced the checkpoint tail after decode.
local function old_projection(conversation, event)
  local ctx = projection.context(conversation, { provider = event.provider, model = event.model,
    history_cutoff = event.history_cutoff, view = "history" })
  ctx.watermark, ctx.pending_compaction = event.context_watermark, nil
  local req = {}
  for _, key in ipairs({ "request_id", "conversation_id", "epoch_id", "history_id", "context_watermark",
      "history_cutoff", "provider", "model", "provider_options", "trigger", "tool_call_id" }) do
    req[key] = event[key]
  end
  local input = json.decode(json.encode({ request = req, context = ctx }))
  ctx = input.context
  if ctx.compaction then
    ctx.tail_messages = {}
    for i = ctx.compaction.history_cutoff + 1, #ctx.messages do
      ctx.tail_messages[#ctx.tail_messages + 1] = domain.copy(ctx.messages[i])
    end
  end
  return input
end

local function native_frames(input)
  local t = adapter.translator(provider, {})
  local plan = assert(t.compact_context(input))
  native = {}
  t.deliver(plan.create)
  if plan.restore then t.deliver(plan.restore) end
  for _, msg in ipairs(plan.messages) do
    t.deliver({ kind = t.kinds.chat_append, chat_id = plan.chat_id, message = msg })
  end
  t.deliver(plan.compact)
  return native
end

-- Object member order is not part of the envelope contract. Array positions
-- and decoded strings (including message content) compare exactly.
local function same_json(actual, expected)
  if type(actual) ~= "table" or type(expected) ~= "table" then return actual == expected end
  if json.is_array(actual) ~= json.is_array(expected) then return false end
  for key, value in pairs(actual) do
    if not same_json(value, expected[key]) then return false end
  end
  for key in pairs(expected) do
    if actual[key] == nil then return false end
  end
  return true
end

local function same_envelope(actual, expected)
  return same_json(json.decode(actual), json.decode(expected))
end

assert(not same_envelope("[]", "{}"))

local sample = '{"options":{"a":1,"b":2},"chunks":["first ","second"]}'
assert(same_envelope(sample, '{"chunks":["first ","second"],"options":{"b":2,"a":1}}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2}}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["first "]}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["second","first "]}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["first","second"]}'))

local format = "chatgpt.responses.compaction.v1"
for _, compatible in ipairs({ true, false }) do
  local id = compatible and "restore" or "fallback"
  local fixture = require("libs.conversation-manager.service").new()
  local writer, history_reader = fixture:writer(), fixture:reader()
  local n = 0
  local function fact(kind, fields)
    n = n + 1
    local f = domain.copy(fields)
    f.kind, f.event_id, f.conversation_id = kind, id .. ":" .. n, id
    local state, err, _, event = writer:append(f)
    assert(state, err and err.code)
    return event
  end
  local function start(message_id, role, text)
    fact("message_started", { message_id = message_id, role = role, authored_prompt = role == "user" and text or nil })
    fact("content_chunk_appended", { message_id = message_id, chunk = { kind = "text", data = text } })
  end
  local function close(message_id)
    return fact("message_completed", { message_id = message_id })
  end
  local function live()
    return history_reader:context(id, { provider = provider, model = model })
  end
  local function admit(request_id, cutoff)
    local ctx = live()
    return fact("context_compaction_requested", { request_id = request_id, provider = provider, model = model,
      provider_options = json.decode('{"service_tier":"fast","opaque":{"empty":[]}}'),
      history_id = ctx.history_id, epoch_id = ctx.policy_state.epoch_id,
      context_watermark = ctx.watermark, history_cutoff = cutoff, trigger = "manual" })
  end
  local function complete(event, cp_format, artifact)
    fact("context_compaction_completed", { request_id = event.request_id, history_id = event.history_id,
      epoch_id = event.epoch_id, provider = provider, model = model,
      compatibility = { provider = provider, model = model, format = cp_format },
      checkpoint = { provider = provider, model = model, format = cp_format,
        artifact = { items = { { type = "compaction", encrypted_content = artifact } } } },
    })
  end
  fact("created", { provenance = { provider = provider, model = model } })
  start("prefix", "user", "prefix"); close("prefix")
  complete(admit("seed", 1), compatible and format or "opaque.other.v1", "seed artifact")
  start("late", "assistant", "late close")
  start("tail", "user", "accepted tail"); close("tail")
  local tail_path = live().history_id
  local event = admit("target", 2)
  local baseline = old_projection(writer:owned(id), event)
  eq(#baseline.context.messages, 2)
  eq(#baseline.context.tail_messages, 1)
  local expected = native_frames(baseline)
  local expected_kinds = compatible
    and { "chat.create", "chat.compaction.restore", "chat.append", "chat.compact" }
    or { "chat.create", "chat.append", "chat.append", "chat.compact" }
  eq(#expected, #expected_kinds)
  for i, kind in ipairs(expected_kinds) do eq(json.decode(expected[i]).body.kind, provider .. "." .. kind) end

  local delta = { kind = "conversation.projection.delta", conversation_id = id, sequence = event.sequence,
    change = projection.change(writer:owned(id), event) }
  local function dispatch(sequence)
    local spec = assert(compositor.spawn_spec(provider, { "unused" }, {
      selected_provider = function() return provider end,
      translator = adapter.translator, conversations = history_reader, tool_gate = "gate",
    }))
    local wire = domain.copy(delta); wire.sequence = sequence
    native, published = {}, {}
    spec.to_plugin({ json.decode(json.encode({ from = "conversation-manager", body = wire })) })
    return native
  end
  local function assert_parity(stage)
    local accepted = assert(history_reader:accepted_compaction(id, "target", event.sequence))
    assert(domain.equal(accepted, baseline), id .. ": accepted input changed after " .. stage)
    local actual = dispatch(event.sequence)
    assert(#actual == #expected, id .. ": frame count after " .. stage)
    for i, payload in ipairs(actual) do
      assert(same_envelope(payload, expected[i]), id .. ": " .. expected_kinds[i] .. " envelope after " .. stage
        .. "\nexpected " .. expected[i] .. "\nactual   " .. payload)
    end
  end

  assert_parity("acceptance")
  local late = close("late") -- Its history id is inside the accepted head, but it was still open then.
  start("new-tail", "assistant", "new tail"); close("new-tail")
  local live_frames = native_frames(old_projection(writer:owned(id), event))
  local differs = #live_frames ~= #expected
  for i, payload in ipairs(expected) do
    if live_frames[i] and not same_envelope(live_frames[i], payload) then differs = true end
  end
  assert(differs, "the late completion must change the live provider input")
  assert_parity("late close and tail growth")
  complete(event, format, "advanced artifact")
  eq(live().compaction.request_id, "target")
  assert_parity("checkpoint advance")
  fact("rewind_committed", { target_history_id = tail_path, expected_head = live().history_id })
  start("branch", "user", "replacement branch"); close("branch")
  eq(live().compaction.request_id, "seed")
  assert_parity("rewind and branch replacement")

  eq(#dispatch(nil), 0)
  eq(#dispatch(late.sequence), 0) -- A real sequence for the same conversation, but not this request.
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.failed")
  eq(published[1].error.code, "compaction_binding_not_found")
end
nefor.engine = old_engine
