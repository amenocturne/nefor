local join = require("feedback-acceptance")
local owner = { session_id = "s", conversation_id = "c", turn_id = "t", run_id = "r", actor_id = "lead-model" }
local one = { exchange_id = "exchange:1", message_id = "m:1", result_event_id = "event:1", message_event_id = "event:2", result = "full bytes" }
local two = { exchange_id = "exchange:2", message_id = "m:2", result_event_id = "event:3", message_event_id = "event:4", result = "sibling bytes" }
local function receipt(item, kind, sequence, over)
  local event = { event_id = item[kind .. "_event_id"], conversation_id = owner.conversation_id,
    turn_id = owner.turn_id, run_id = owner.run_id, actor_id = owner.actor_id, sequence = sequence }
  if kind == "result" then
    event.allocation = "continuation"
    event.kind, event.exchange_id, event.result, event.original_size = "tool_result_recorded", item.exchange_id, item.result, #item.result
  else
    event.kind, event.message_id = "message_completed", item.message_id
  end
  for k,v in pairs(over or {}) do event[k] = v end
  return { kind = "conversation.fact.recorded", session_id = owner.session_id, duplicate = false, event = event }
end
local accepts, falls = 0, 0
local function new(expected)
  return join.new(owner, expected, function() accepts = accepts + 1 end, function() falls = falls + 1 end)
end
assert(not new({}) and not new({one,one}))
local complete = assert(new({one,two}))
complete.observe(receipt(one, "result", 11)); complete.observe(receipt(one, "message", 12))
complete.observe(receipt(two, "result", 13))
assert(accepts == 0 and falls == 0, "all covered outputs need both receipts")
complete.observe(receipt(two, "message", 15)); complete.fallback()
assert(accepts == 1 and falls == 0)
local wrong = assert(new({one}))
wrong.observe(receipt(one,"result", 11, { result = "different!" }))
wrong.observe(receipt(one,"message", 12)); wrong.fallback()
assert(accepts == 1 and falls == 1)
local early = assert(new({one}))
early.observe(receipt(one,"message", 12)); assert(falls == 2)
local replayed = assert(new({one}))
local duplicate = receipt(one,"result",11); duplicate.duplicate = true
replayed.observe(duplicate); assert(falls == 3)
local rejected = assert(new({one}))
rejected.observe({kind="conversation.fact.rejected", event_id=one.result_event_id}); assert(falls == 4)
local wrong_owner = assert(new({one}))
wrong_owner.observe(receipt(one,"result",11,{actor_id="other"})); assert(falls == 5)
local absent = assert(new({one}))
absent.observe(receipt(two,"result",11)); assert(falls == 5)
absent.fallback(); absent.fallback(); assert(falls == 6)

-- The expected identities have to come from the writer, not a reconstruction
-- of event numbering after the fact. Check actual recorded body identities.
local writes = {}
local facts = require("conversation-facts").new { conversation_id = owner.conversation_id,
  turn_id = owner.turn_id, provenance = { run_id = owner.run_id, actor_id = owner.actor_id },
  emit = function(event) writes[#writes + 1] = event end }
facts:start_tool_exchange("assistant-message", "exact-exchange", "exact-call", "read_file")
local message_id, identity = facts:message({role = "tool", tool_call_id = "exact-call", name = "read_file",
  content = "exact read bytes"}, nil, "continuation", true)
assert(identity and identity.message_id == message_id and identity.exchange_id == "exact-exchange")
assert(writes[#writes-1].kind == "tool_result_recorded" and writes[#writes-1].event_id == identity.result_event_id)
assert(writes[#writes].kind == "message_completed" and writes[#writes].event_id == identity.message_event_id)
assert(writes[#writes-1].result == "exact read bytes")
local _, not_available = facts:message({role = "tool", tool_call_id = "unbound", content = "not settled"}, nil, "continuation", true)
assert(not not_available)

local noop = function() end
local broker = require("compaction-broker").new { scope = "scope", emit = noop, complete = noop, live = function() return true end }
local function pending(item)
  for _, e in ipairs({item.result_event_id, item.message_event_id}) do
    broker.emit { event_id = e, conversation_id = owner.conversation_id }
  end
end
local observer = assert(new({one}))
assert(not broker.watch_feedback(owner, {one.result_event_id}, observer.observe, observer.fallback))
pending(one)
local detach = assert(broker.watch_feedback(owner, {one.result_event_id,one.message_event_id}, observer.observe, observer.fallback))
assert(not broker.watch_feedback(owner, {one.result_event_id}, observer.observe, observer.fallback))
broker.event("wrong-source", receipt(one,"result",11))
local replay = receipt(one,"result",11); replay.replay = true
broker.event("conversation-manager", replay)
assert(accepts == 1 and falls == 6)
broker.event("conversation-manager",receipt(one,"result",11))
broker.event("conversation-manager",receipt(one,"message",12))
detach()
assert(accepts == 2 and falls == 6)
pending(two)
local shutdown = assert(new({two}))
assert(broker.watch_feedback(owner,{two.result_event_id,two.message_event_id},shutdown.observe,shutdown.fallback))
broker.detach_owner({})
assert(falls == 6)
broker.detach_owner(owner)
broker.event("conversation-manager",receipt(two,"result",13))
broker.interrupt("done")
assert(accepts == 2 and falls == 7)

-- A throwing optional observer cannot strand an already-settled barrier.
local failed_receipts, failed_aborts, barriers = 0, 0, 0
local scoped = require("compaction-broker").new { scope = "scope", emit = noop, complete = noop,
  live = function() return true end, observer_failed = function() failed_receipts = failed_receipts + 1 end }
local function await(event_id)
  scoped.emit { event_id = event_id, conversation_id = owner.conversation_id }
  scoped.facet(owner).barrier({ conversation_id = owner.conversation_id }, function(outcome)
    barriers = barriers + 1
    return outcome
  end)
end
await(one.result_event_id)
assert(scoped.watch_feedback(owner, {one.result_event_id}, function() error("receipt throw") end,
  function() failed_aborts = failed_aborts + 1; error("abort throw") end))
scoped.event("conversation-manager", receipt(one,"result",11))
scoped.pump()
assert(barriers == 1 and failed_receipts == 2 and failed_aborts == 1)
await(two.result_event_id)
assert(scoped.watch_feedback(owner, {two.result_event_id}, noop, function() error("abort throw") end))
scoped.interrupt("done")
scoped.pump()
assert(barriers == 2 and failed_receipts == 3)

-- A run can be interrupted or an actor detached after the manager accepted
-- the complete cohort but before the later evidence carrier reaches the VM.
-- Keep the exact original bytes until that interval closes.
for _, disposition in ipairs({"interrupt", "detach"}) do
  local opening = "writer-opening"
  local exact = "original batch bytes"
  local writer = require("feedback-writer-cohort")
  local discarded, saved, manager_done = false, nil, false
  local cohort_broker = require("compaction-broker").new {
    emit = function() end, live = function() return true end, complete = function() end,
  }
  local result_id, completion_id = "w-result", "w-completion"
  local cohort = writer(opening, { result_id, completion_id }, function() discarded = true end)
  for _, id in ipairs({ result_id, completion_id }) do
    cohort_broker.emit({ kind = "message_completed", event_id = id, conversation_id = "conv" })
  end
  local consumed = 0
  assert(cohort_broker.watch_feedback("worker", { result_id, completion_id }, function(body)
    consumed = consumed + 1
    cohort.canonical(body.event.event_id, body.event.sequence)
    if consumed == 2 then manager_done = true; cohort.exact_acceptance() end
  end, function() cohort.terminal(); saved = exact end, true))
  for seq, id in ipairs({result_id, completion_id}) do
    assert(cohort_broker.event("conversation-manager", {kind="conversation.fact.recorded",
      duplicate=false,event={kind="message_completed",event_id=id,sequence=seq,conversation_id="conv"}}))
  end
  assert(manager_done and saved == nil and not discarded)
  if disposition == "interrupt" then cohort_broker.interrupt("stop") else cohort_broker.detach_owner("worker") end
  cohort.written(result_id, 1, opening); cohort.written(completion_id, 2, opening)
  assert(saved == exact and not discarded, disposition)
end
