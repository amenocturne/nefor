local turn = dofile(_repo_root .. "/tests/lua/mag-kernel/turn_fixture.lua")
local t = turn { provider = "mock", tools = {}, live = true, policy = { constructor = "Thresholds",
  value = { soft_percent = 60, step_percent = 10, hard_percent = 90 } } }
local function begin(id, occurrence, model)
  local absent = { present = false, value = "" }
  t.fire(id, "Begin", { turn_id = id, occurrence = occurrence,
    selection = { provider = "mock", model = model, reasoning_effort = absent, provider_options = {} },
    messages = {{ content = id, submission_ids = nefor.json.mark_array({}),
      delivery_id = absent, input_cause = absent, authored_prompt = { present = true, value = id } }} })
end
begin("seed", 1, "offline")
t.event { event = "completed", result = { text = "answer", usage = { total_tokens = 95 } } }
assert(#t.operations == 0)
begin("old", 2, "offline")
local operation = assert(t.operations[1])
assert(#t.requests == 1)
t.fire("unrelated", "StopTurn", { turn_id = "other", reason = "unrelated" })
assert(#t.operations == 1)
t.fire("stop", "StopTurn", { turn_id = "old", reason = "addressed stop" })
assert(t.operations[2].kind == "conversation.context.compact.cancel")
assert(t.operations[2].request_id == operation.request_id)
t.step { kind = "conversation.context.compact.accepted", request_id = operation.request_id, conversation_id = "worker" }
t.step { kind = "conversation.fact.recorded", event = { kind = "context_compaction_completed",
  conversation_id = "worker", request_id = operation.request_id } }
assert(#t.requests == 1)
begin("fresh", 3, "new")
assert(#t.requests == 2 and t.requests[2].model == "new")
local interruptions = 0
for _, fact in ipairs(t.facts) do
  if fact.kind == "turn_interrupted" then
    assert(fact.turn_id == "old")
    interruptions = interruptions + 1
  end
end
assert(interruptions == 1)
