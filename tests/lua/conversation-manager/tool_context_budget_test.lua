local domain = require("libs.conversation-manager.domain")
local model_context = require("libs.model-context")
local projection = require("libs.conversation-manager.projection")

local archive, current = {}, nil
local function add(kind, fields, reject)
  local event = fields or {}
  event.kind, event.sequence, event.conversation_id = kind, #archive + 1, "c"
  event.event_id = "event:" .. event.sequence
  local folded, failure = domain.fold(current, event)
  if reject then
    assert(not folded and failure.code == reject, failure and failure.code)
    assert(current.last_sequence == #archive)
  else
    assert(folded, failure and failure.code)
    archive[#archive + 1], current = event, folded
  end
end

local raw = ("large Ä字🜁 "):rep(10000)
local prepared, size = model_context.prepare_text(raw)
local image = { type = "media", media_type = "image/png", occurrence = "image-test" }
local error_prefix = "[tool error] "
local error_body = error_prefix .. raw
local prepared_error, error_size = model_context.prepare_text(error_body)
assert(size and error_size and prepared_error:sub(1, #error_prefix) == error_prefix)
local entries = {
  { value = prepared, original_size = size, output_path = "artifact-a" },
  { value = image },
  { value = error_body },
  { value = "legacy preview" },
  { value = raw }, -- workflow nudge: shares the budget but not a tool settlement
  { value = raw },
}
local expected, budgets = model_context.project_tool_contents_with_budgets(entries)
assert(budgets[2] == nil and expected[2] == image)
assert(budgets[1] < model_context.ITEM_LIMIT and budgets[3] < model_context.ITEM_LIMIT)
assert(expected[1] ~= model_context.project_tool_contents({ entries[1] })[1])
for i in pairs(budgets) do assert(utf8.len(expected[i]) and #expected[i] <= budgets[i]) end

add("created", { provenance = { provider = "p", model = "m", surface = "lead" } })
add("message_started", { message_id = "assistant", role = "assistant" })
local ids = { "success", "image", "failure", "legacy", "zero" }
for _, id in ipairs(ids) do
  add("tool_exchange_started", { message_id = "assistant", exchange_id = "x-" .. id, tool_call_id = id })
  add("tool_call_completed", { exchange_id = "x-" .. id, call = { id = id, name = "fixture", arguments = {} } })
end
add("message_completed", { message_id = "assistant" })
for _, id in ipairs(ids) do
  add("message_started", { message_id = "result-" .. id, role = "tool", tool_call_id = id })
  add("message_completed", { message_id = "result-" .. id })
end

local invalid = "invalid_tool_context_budget"
for _, value in ipairs({ -1, 0.5, model_context.ITEM_LIMIT + 1, "1" }) do
  add("tool_result_recorded", { exchange_id = "x-success", result = prepared,
    allocation = "continuation", context_budget = value }, invalid)
end
add("tool_result_recorded", { exchange_id = "x-success", result = prepared, context_budget = 1 }, invalid)
add("tool_result_recorded", { exchange_id = "x-success", result = prepared,
  allocation = "continuation", context_budget = 1, context_preview = "duplicate" }, invalid)
add("tool_result_recorded", { exchange_id = "x-image", result = image,
  allocation = "continuation", context_budget = 1 }, invalid)

add("tool_result_recorded", { exchange_id = "x-zero", result = "nonempty",
  allocation = "continuation", context_budget = 0 })
add("tool_result_recorded", { exchange_id = "x-legacy", result = "old canonical ends",
  allocation = "continuation", context_preview = expected[4] })
add("tool_error_recorded", { exchange_id = "x-failure", error = prepared_error:sub(#error_prefix + 1),
  error_format = "prefixed", original_size = error_size, allocation = "continuation", context_budget = budgets[3] })
add("tool_result_recorded", { exchange_id = "x-image", result = image, allocation = "continuation" })
local not_ready, reason = projection.tool_result_text(current, "failure")
assert(not_ready == nil and reason == "tool_result_not_settled")
add("tool_result_recorded", { exchange_id = "x-success", result = prepared, original_size = size,
  output_path = "artifact-a", allocation = "continuation", context_budget = budgets[1] })

local replay
for _, event in ipairs(archive) do replay = assert(domain.fold(replay, event)) end
for _, state in ipairs({ current, replay }) do
  assert(projection.tool_result_text(state, "success") == expected[1])
  assert(projection.tool_result_text(state, "failure") == expected[3])
  assert(projection.tool_result_text(state, "legacy") == expected[4])
  assert(projection.tool_result_text(state, "zero") == "")
  local messages = projection.context(state, { view = "history" }).messages
  assert(messages[2].content == expected[1] and messages[3].content.occurrence == image.occurrence)
  assert(messages[4].content == expected[3] and messages[5].content == expected[4] and messages[6].content == "")
  assert(state.exchange_by_id["x-success"].context_preview == nil)
end
