-- How a model's turn is written down: libs/conversation-facts.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local eq = T.eq

-- A call keeps the id that the provider knows it by, and gets its own result.
do
  local chat = T.chat()
  local turn = require("libs.conversation-facts").new { conversation_id = "c", turn_id = "t", provenance = { run_id = "run" },
    emit = function(fact) chat.add(fact.kind, fact) end }
  turn:start_turn()
  turn:message { role = "assistant", content = "reading", tool_calls = {
    { id = "call_1", name = "read", args = { path = "a" } },
    { id = "call_2", ["function"] = { name = "read", arguments = '{"path":"b"}' } }, -- as OpenAI writes it
    { id = "call_3", name = "read", args = { path = "c" } } } }
  turn:message({ role = "tool", tool_call_id = "call_2", content = "text of b" }, nil, "continuation")
  turn:message({ role = "tool", tool_call_id = "call_1", error = "no such file" }, nil, "continuation")
  turn:message({ role = "tool", tool_call_id = "call_3", content = "" }, nil, "continuation")
  turn:complete_turn()

  local read = chat.context { provider = "p", model = "m" }.messages
  local calls, results = {}, {}
  for i, call in ipairs(read[1].tool_calls) do calls[i] = { call.id, call.name, call.arguments.path } end
  eq({ read[1].text, calls }, { "reading", { { "call_1", "read", "a" }, { "call_2", "read", "b" }, { "call_3", "read", "c" } } })
  for i = 2, #read do results[i - 1] = { read[i].tool_call_id, read[i].text or read[i].content } end
  eq(results, { { "call_2", "text of b" }, { "call_1", "[tool error] no such file" }, { "call_3", "" } })
end
