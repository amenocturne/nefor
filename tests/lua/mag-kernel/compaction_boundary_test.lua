local turn = dofile(_repo_root .. "/tests/lua/mag-kernel/turn_fixture.lua")
local function worker()
  local tools = { "read" }
  local t = turn { provider = "mock", tools = tools, policy = { constructor = "Thresholds",
    value = { soft_percent = 60, step_percent = 10, hard_percent = 90 } } }
  t.fire("start", "Left", "start")
  assert(#tools == 1 and t.requests[1].tools[2] == "self_compact")
  return t
end
local t = worker()
t.event { event = "completed", result = { tool_calls = {
  { id = "self", name = "self_compact", arguments = {} }, { id = "r", name = "read", arguments = {} },
} } }
assert(#t.done.start.value.calls == 1 and t.done.start.value.calls[1].id == "r")
assert(#t.requests == 1 and #t.operations == 0)
t.feedback({ { id = "r", name = "read", output = "ordinary" } })
assert(#t.requests == 2 and #t.operations == 0)
local view = assert(t.reader:context("worker", { provider = "mock", model = "offline" }))
assert(view.messages[4].tool_call_id == "self" and view.messages[4].content:find("compaction_notification_required", 1, true))
assert(view.messages[3].tool_call_id == "r" and view.messages[3].content == "ordinary")
local hard = worker()
hard.event { event = "completed", result = { text = "final", usage = { total_tokens = 95 } } }
assert(#hard.operations == 0)
hard.fire("next", "Left", "continue")
assert(#hard.operations == 1 and #hard.requests == 1)
hard.step { kind = "conversation.context.compact.rejected", request_id = hard.operations[1].request_id,
  conversation_id = "worker", code = "compaction_recovery_required" }
assert(#hard.requests == 1 and hard.done.next == "compaction_recovery_required")
