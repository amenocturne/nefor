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
  turn:message { role = "tool", tool_call_id = "call_2", content = "text of b" }
  turn:message { role = "tool", tool_call_id = "call_1", error = "no such file" }
  turn:message { role = "tool", tool_call_id = "call_3", content = "" }
  turn:complete_turn()

  local read = chat.context { provider = "p", model = "m" }.messages
  local calls, results = {}, {}
  for i, call in ipairs(read[1].tool_calls) do calls[i] = { call.id, call.name, call.arguments.path } end
  eq({ read[1].content, calls }, { "reading", { { "call_1", "read", "a" }, { "call_2", "read", "b" }, { "call_3", "read", "c" } } })
  for i = 2, #read do results[i - 1] = { read[i].tool_call_id, read[i].tool_name, read[i].content } end
  eq(results, { { "call_2", "read", "text of b" }, { "call_1", "read", "[tool error] no such file" }, { "call_3", "read", "" } })
end

-- What is written down of a turn, and nothing after its end.
do
  local facts = {}
  local turn = require("libs.conversation-facts").new { conversation_id = "c", turn_id = "t", emit = function(fact)
    facts[#facts + 1] = fact
  end }
  -- What the conversation begins with is kept as it is.
  turn:seed_message { role = "assistant", content = "", tool_calls = { { id = "a", name = "read", args = {} }, { id = "b", name = "read", args = {} } } }
  for i, before in ipairs { { content = "text", role = "tool", tool_call_id = "a" },
    { content = "failed: no file", error = "no file", role = "tool", tool_call_id = "b" } } do
    facts = {}
    turn:seed_message(before)
    eq({ facts[2].kind, facts[2].result, facts[2].error, facts[2].error_content, facts[2].turn_id },
      i == 1 and { "tool_result_recorded", "text" } or { "tool_error_recorded", nil, "no file", "failed: no file" })
  end
  facts = {}

  -- The facts since the last look: their kinds, and the last but one.
  local function written()
    local kinds, telling = {}, facts[#facts - 1]
    for i, fact in ipairs(facts) do kinds[i] = fact.kind end
    facts = {}
    return kinds, telling
  end
  local prompt = { submission_ids = { "s" }, input_cause = "internal_async_completion", delivery_id = "d",
    authored_prompt = "typed", role = "user" }
  prompt.content = { value = 1 }
  turn:message(prompt)
  for field, value in pairs(prompt) do if field ~= "content" then eq(facts[1][field], value, field) end end
  local kinds, telling = written()
  eq({ kinds, telling.chunk }, { { "message_started", "content_chunk_appended", "message_completed" },
    { kind = "structured", data = { value = 1 } } })

  turn:message { role = "assistant", content = "a text" }
  kinds, telling = written()
  eq(telling.chunk, { kind = "text", data = "a text" })

  turn:message { role = "assistant", content = "", tool_calls = { { id = "call", name = "read", args = {} } } }
  eq(written(), { "message_started", "tool_exchange_started", "tool_call_completed", "message_completed" })
  turn:message { role = "tool", tool_call_id = "call", content = "four" }
  kinds, telling = written()
  eq({ telling.result, telling.original_size, telling.allocation }, { "four", 4, "continuation" })

  local message = turn:start_message("assistant")
  turn:interrupt_message(message, { reason = "stopped" }, "discarded")
  eq({ facts[2].detail, facts[2].visibility }, { { reason = "stopped" }, "discarded" })
  written()
  turn:interrupt_turn { reason = "stopped" }
  turn:message { role = "user", content = "too late" }
  kinds, telling = written()
  eq(kinds, { "turn_interrupted" })
end
