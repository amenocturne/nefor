local function assert_eq(a, b, message) assert(a == b, message) end
-- The model side keeps a tool's reply until its handle arrives, and no longer
-- than the turn that asked: the lead's run lasts the whole session.
do
  local index = require("nodes.turn.tool_replies").new()
  local conversations = { lead = true }
  local function call(id)
    index.observe({ kind = "gate.tool.invoke", id = id,
      invocation = { capability_id = id, run_id = "run", conversation_id = "lead" } }, conversations)
  end
  local function take(id)
    return index.take({ results = { { id = "call", name = "read", origin = { constructor = "Conversation", value = "lead" },
      settlement = { constructor = "Returned", value = id } } } }, "lead")
  end
  call("taken")
  index.observe({ kind = "tool.result", id = "taken", output = "text" }, conversations)
  assert_eq(take("taken")[1].output, "text")
  assert_eq(take("taken"), nil, "a reply is taken once")
  call("late")
  index.turn_ended("lead")
  index.observe({ kind = "tool.result", id = "late", output = "too late" }, conversations)
  assert_eq(take("late"), nil, "a finished turn keeps no reply")
end

print("mag-kernel tools_test: all assertions passed")
