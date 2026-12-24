local function assert_eq(actual, expected, message)
  if actual ~= expected then
    error(string.format("assertion failed: %s\n  expected: %s\n  actual:   %s",
      message, tostring(expected), tostring(actual)), 2)
  end
end

local turn = dofile(_repo_root .. "/tests/lua/mag-kernel/turn_fixture.lua")
local t = turn { provider = "p", tools = { "read_file" } }
local facts = t.facts
t.fire("start", "Left", "inspect")
t.event { event = "usage", usage = { input_tokens = 12, output_tokens = 7 },
  latest_response_usage = { kind = "completed_response", total_tokens = 19 },
}
t.event { event = "completed",
  result = {
    text = "checking", finish_reason = "tool_calls", model = "round-model", duration_ms = 31,
    provider_context = {
      provider = "chatgpt", format = "chatgpt.responses.output_items.v1",
      model = "gpt-5.6-sol",
      artifact = { items = { { type = "reasoning", encrypted_content = "sealed" } } },
    },
    tool_calls = { { id = "call-footer", name = "read_file", arguments = { path = "x" } } },
  } }

local tool_completion
for _, fact in ipairs(facts) do
  if fact.kind == "message_completed" and fact.finish_reason == "tool_calls" then
    tool_completion = fact
  end
end
assert(tool_completion, "tool-call assistant entry has a terminal completion fact")
assert_eq(tool_completion.model, "round-model", "tool-call completion keeps the provider model")
assert_eq(tool_completion.completion.latest_response_usage.total_tokens, 19, "round exact total survives canonical metadata")
assert_eq(tool_completion.duration_ms, 31, "tool-call completion keeps provider duration")
assert_eq(tool_completion.usage.output_tokens, 7, "tool-call completion keeps what the provider counted")
assert_eq(tool_completion.provider_context.artifact.items[1].encrypted_content, "sealed",
  "tool-call completion keeps provider-native continuation state")

t.feedback({ { id = "call-footer", name = "read_file", output = "result" } })
assert(#t.requests == 2)
t.event { event = "completed", result = { text = "done", finish_reason = "stop", usage = { total_tokens = 22 } } }
assert(t.done.feedback.value.value == "done")
assert_eq(facts[#facts].kind, "turn_completed", "the final provider round still completes the turn")

local final_assistant
for _, fact in ipairs(facts) do
  if fact.kind == "message_completed" and fact.finish_reason == "stop" then final_assistant = fact end
end
assert_eq(final_assistant.completion.latest_response_usage.total_tokens, 22,
  "generic successful total-only response supplies exact per-round metadata")
assert(final_assistant.model == "offline" and final_assistant.duration_ms == nil)
