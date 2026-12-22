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
local c = add("context_notice_appended", binding("n"))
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
-- The live manager acknowledges each accepted command. Resume never restarts pending work.
local runtime = require("libs.conversation-manager.runtime")
local live_service = require("libs.conversation-manager.service").new()
local emitted = {}
local actor = runtime.build({service=live_service,json=nefor.json,now=function() return "t" end,
  emit=function(payload) emitted[#emitted+1]=nefor.json.decode(payload).body end})
local function receive(body)
  actor.receive_msg({payload=nefor.json.encode({from="conversation-manager",body=body})})
end
receive({kind="conversation.fact.append",fact={kind="created",event_id="live",conversation_id="live",provenance={provider="p",model="m"}}})
local function command(kind,body)
  body=domain.copy(body); body.kind=kind
  receive(body)
  return emitted[#emitted]
end
local function read() return live_service:reader():context("live",{provider="p",model="m"}) end
local live=assert(read())
local receipt=assert(command("conversation.context.notice.append",{conversation_id="live",expected_watermark=live.watermark,
  notice_data={milestone_percent=80,measured_percent=81,total_tokens=81,regular_window=100},text="notice"}).receipt)
eq(receipt.kind,"Accepted")
local included=assert(command("conversation.context.notice.bind",{conversation_id="live",notice_id=receipt.notice_id,
  epoch_id=receipt.epoch_id,provider="p",model="m",request_id="live-response",context_watermark=receipt.watermark}).receipt)
eq(included.kind,"Accepted")
assert(command("conversation.context.notice.acknowledge",{conversation_id="live",notice_id=receipt.notice_id,
  epoch_id=receipt.epoch_id,provider="p",model="m",request_id="live-response",context_watermark=receipt.watermark}).receipt)
live=assert(read())
eq(live.policy_state.delivered_notice_id,receipt.notice_id)
local pending={conversation_id="live",request_id="pending",provider="p",model="m",epoch_id=receipt.epoch_id,
  history_id=live.history_id,context_watermark=live.watermark,history_cutoff=1,trigger="manual"}
eq(command("conversation.context.compact.request",pending).kind,"conversation.context.compact.accepted")
local recorded
for _, body in ipairs(emitted) do
  if body.kind=="conversation.fact.recorded" and body.event.kind=="context_compaction_requested" then recorded=body.event end
end
assert(recorded)
receive({kind="conversation.provider.invoke.request",conversation_id="live",request_id="blocked",provider="p",model="m"})
eq(emitted[#emitted].code,"compaction_pending")
local all={}
for _, body in ipairs(emitted) do if body.kind=="conversation.fact.recorded" then all[#all+1]=body.event end end
live_service:writer():reset(); emitted={}
for _, event in ipairs(all) do receive({kind="conversation.fact.recorded",event=event}) end
for _, body in ipairs(emitted) do
  assert(body.kind~="conversation.provider.invoke")
  assert(not (body.change and body.change.kind=="context_compaction_pending"),"refolding facts must not schedule a pending operation")
end
local recovered=assert(read())
eq(recovered.pending_compaction.request_id,"pending")
eq(command("conversation.context.compact.cancel",{conversation_id="live",request_id="pending",
  reason="explicit resume recovery"}).kind,"conversation.context.compact.cancelled")
eq(read().pending_compaction,nil)
eq(command("conversation.context.compact.cancel",{conversation_id="live",request_id="pending"}).code,
  "compaction_request_not_pending")
eq(read().policy_state.delivered_notice_id,receipt.notice_id)
-- Native completion rejection closes canonical pending as failure, not success.
live=assert(read())
local rejected={conversation_id="live",request_id="reject-native",provider="p",model="m",
  epoch_id=live.policy_state.epoch_id,history_id=live.history_id,context_watermark=live.watermark,
  history_cutoff=1,trigger="manual"}
eq(command("conversation.context.compact.request",rejected).kind,"conversation.context.compact.accepted")
local completion=terminal(rejected,true)
completion.kind="conversation.context.compact.complete"
completion.optional_usage={kind="completed_response",total_tokens=-1}
local wrong=domain.copy(completion); wrong.model="wrong"
receive(wrong)
eq(read().pending_compaction.request_id,"reject-native")
receive(completion)
local settled=assert(read())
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
local late=assert(read())
eq(late.pending_compaction,nil); eq(late.policy_state.epoch_id,live.policy_state.epoch_id)
print("conversation_manager_compaction_test: all assertions passed")

-- Capture the actual ChatGPT plugin stdin frames, not a re-encoding of the
-- translator request. No provider process or credentials are needed.
local adapter = require("chatgpt-provider")
local compositor = require("libs.compositors.provider")
local json = nefor.json
local parity = dofile(... .. "/compaction_parity_fixture.lua")
local provider = parity.provider
local native, published = {}, {}
local old_engine = nefor.engine
nefor.engine = {
  now = function() return "t" end,
  deliver = function(peer, payload)
    eq(peer, provider)
    native[#native + 1] = payload
    return true
  end,
  send = function(payload) published[#published + 1] = json.decode(payload).body end,
}

local function native_frames(baseline_input)
  local t = adapter.translator(provider, {})
  native = {}
  parity.deliver_baseline(t, baseline_input)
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

for _, compatible in ipairs({ true, false }) do
  local case = parity.new(compatible, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}'))
  local id, event, baseline = case.id, case.event, case.baseline
  local delta, history_reader = case.delta, case.reader
  local expected = native_frames(baseline)
  eq(#expected, 1)
  local compact_body = json.decode(expected[1]).body
  eq(compact_body.kind, provider .. ".compaction.request")
  eq(compact_body.request_id, event.request_id)
  eq(compact_body.conversation_id, id)
  eq(compact_body.model, parity.model)
  eq(compact_body.trigger, "manual")
  assert(same_json(compact_body.provider_options, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}')))
  local source = baseline.context
  local messages = compatible and source.tail_messages or source.messages
  assert(json.is_array(compact_body.messages))
  eq(#compact_body.messages, #messages)
  for i, entry in ipairs(messages) do eq(compact_body.messages[i].content, entry.content) end
  assert(same_json(compact_body.model_context_artifact, compatible and source.compaction.checkpoint.artifact or nil))

  local function new_compositor()
    return assert(compositor.spawn_spec(provider, { "unused" }, {
      selected_provider = function() return provider end,
      translator = adapter.translator, conversations = history_reader, tool_gate = "gate",
    }))
  end
  local function notify(spec, notification, sequence)
    local wire = domain.copy(notification); wire.sequence = sequence
    spec.to_plugin({ json.decode(json.encode({ from = "conversation-manager", body = wire })) })
  end
  local function dispatch(sequence)
    native, published = {}, {}
    notify(new_compositor(), delta, sequence)
    return native
  end
  local function assert_parity(stage)
    local accepted = assert(history_reader:accepted_compaction(id, event.request_id, event.sequence))
    assert(domain.equal(accepted, baseline), id .. ": accepted input changed after " .. stage)
    local actual = dispatch(event.sequence)
    assert(#actual == #expected, id .. ": frame count after " .. stage)
    for i, payload in ipairs(actual) do
      assert(same_envelope(payload, expected[i]), id .. ": request envelope after " .. stage
        .. "\nexpected " .. expected[i] .. "\nactual   " .. payload)
    end
  end

  assert_parity("acceptance")
  local late_facts = case.add_late_facts()
  local live_frames = native_frames(case.live_input())
  local differs = #live_frames ~= #expected
  for i, payload in ipairs(expected) do
    if live_frames[i] and not same_envelope(live_frames[i], payload) then differs = true end
  end
  assert(differs, "the late completion must change the live provider input")
  assert_parity("late close and tail growth")

  local spec = new_compositor()
  native, published = {}, {}
  notify(spec, delta, nil)
  notify(spec, delta, late_facts.sequence) -- Same metadata, but the sequence belongs to a different fact.
  eq(#native, 0)
  assert(#published == 0, "a wrong-sequence notification must not publish a terminal")
  eq(case.live().pending_compaction.request_id, event.request_id)
  notify(spec, delta, event.sequence)
  notify(spec, delta, event.sequence)
  eq(#native, 1, "only the matched acceptance can send one native request")
  assert(same_envelope(native[1], expected[1]))
  local commit = { from = provider, body = { kind = provider .. ".compaction.result", request_id = event.request_id,
    model = parity.model, model_context_artifact = { items = { { type = "compaction", encrypted_content = "advanced artifact" } } } } }
  spec.from_plugin({ commit, commit })
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.complete")
  eq(published[1].request_id, event.request_id)
  case.fact("context_compaction_completed", published[1])
  eq(case.live().pending_compaction, nil)
  eq(case.live().compaction.request_id, event.request_id)
  assert_parity("checkpoint advance")
  case.replace_branch()
  eq(case.live().compaction.request_id, "seed")
  assert_parity("rewind and branch replacement")

  local unreadable = case.pending_delta(case.admit("unreadable", case.live().history_length))
  local prefix_msg = case.prefix_message()
  local completed_sequence = prefix_msg.completed_sequence
  -- Simulate a missing historical closure after a valid acceptance.
  prefix_msg.completed_sequence = nil
  native, published = {}, {}
  notify(spec, unreadable, unreadable.sequence)
  notify(spec, unreadable, unreadable.sequence)
  prefix_msg.completed_sequence = completed_sequence
  eq(#native, 0)
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.failed")
  eq(published[1].request_id, "unreadable")
  eq(published[1].error.code, "compaction_prefix_incomplete")
  case.fact("context_compaction_failed", published[1])
  eq(case.live().pending_compaction, nil)
end
nefor.engine = old_engine
