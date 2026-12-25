-- What the model reads of its tools' results; a chat can show the same.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local model_context = require("libs.model-context")
local ROUND = 96 * 1024
local context_of_model = model_context.new { result_bytes = 32 * 1024, round_bytes = ROUND }
local eq = T.eq

local function manager()
  local bus = T.bus()

  -- The text of a call's result, or why there is none.
  function bus.look(call_id, id)
    local text, missing = T.projection.tool_result_text(bus.state(id or "c"), call_id)
    return text or missing
  end

  -- The assistant message `message_id` calls a tool for each of `ids`.
  function bus.calls(message_id, ids)
    bus.add("c", "message_started", { message_id = message_id, role = "assistant" })
    for _, id in ipairs(ids) do
      bus.add("c", "tool_exchange_started", { message_id = message_id, exchange_id = "x:" .. id, tool_call_id = id })
      bus.add("c", "tool_call_completed", { exchange_id = "x:" .. id, call = { id = id, name = "read", arguments = {} } })
    end
    bus.add("c", "message_completed", { message_id = message_id })
  end

  function bus.result(id, fields, kind)
    bus.add("c", "message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
    fields.exchange_id = "x:" .. id
    bus.add("c", kind or "tool_result_recorded", fields)
    bus.add("c", "message_completed", { message_id = "r:" .. id })
  end

  bus.create("c")
  return bus
end

-- The results of one answer share the room there is. With the room that each got, the model
-- reads the same of it later, whatever else has come since.
do
  local bus = manager()
  bus.calls("batch", { "first", "second", "third", "last", "small" })
  eq(bus.look("first"), "tool_result_not_settled")
  local cut, size = context_of_model.prepare_text(("a"):rep(33 * 1024))
  local entries = {}
  for i = 1, 4 do entries[i] = { value = cut, original_size = size, output_path = "full-output" } end
  entries[5] = { value = "s" }
  local shown, budgets = context_of_model.project_tool_contents(entries)
  local share = (ROUND - 1) // 4
  assert((ROUND - 1) % 4 ~= 0, "one of them gets a byte more")
  eq(budgets, { share + 1, share + 1, share + 1, share, 1 })

  local function long(budget)
    return { result = cut, original_size = size, output_path = "full-output", context_budget = budget }
  end
  bus.result("last", long(share))
  eq({ bus.look("last"), bus.look("first") }, { shown[4], "tool_result_not_settled" })
  bus.result("small", { result = "s", original_size = 1, context_budget = 1 })
  for _, id in ipairs { "third", "second", "first" } do bus.result(id, long(share + 1)) end
  local first, last = bus.look("first"), bus.look("last")
  eq({ first, last }, { shown[1], shown[4] })
  assert(last:find("Full output: full-output", 1, true))
  eq(bus.look("small"), "s")
  local context = bus.store:context("c")
  eq({ context.messages[2].content, context.messages[6].content }, { last, first }, "the model reads the same")

  bus.create("other")
  eq({ bus.look("last", "other"), bus.look("x:last"), bus.look("last", "absent") },
    { "tool_call_not_found", "tool_call_not_found", "tool_call_not_found" })

  local request = { request_id = "compact", provider = "p", model = "m", epoch_id = context.policy_state.epoch_id,
    history_id = context.history_id, context_watermark = context.watermark, history_cutoff = context.history_length, trigger = "manual" }
  bus.add("c", "context_compaction_requested", request)
  request.checkpoint = { provider = "p", model = "m", format = "test", artifact = {} }
  bus.add("c", "context_compaction_completed", request)
  eq(#bus.store:context("c").short_messages, 0)
  eq({ bus.look("first"), bus.look("last") }, { first, last })
end

-- An image, an error and an empty text are three different results.
do
  local bus = manager()
  bus.calls("batch", { "image", "error", "empty" })
  bus.result("image", { result = { type = "media", media_type = "image/png", data = "YQ==" } })
  bus.result("error", { error = "failed" }, "tool_error_recorded")
  bus.result("empty", { result = "" })
  eq({ bus.look("image"), bus.look("error"), bus.look("empty") },
    { "unsupported_tool_result_text", "[tool error] failed", "" })

  -- A call that is still being written can carry the id of a finished one.
  bus.add("c", "message_started", { message_id = "next", role = "assistant" })
  bus.add("c", "tool_exchange_started", { message_id = "next", exchange_id = "new", tool_call_id = "error" })
  eq(bus.look("error"), "[tool error] failed")
end

-- Where the full output is comes with the text.
do
  local bus = manager()
  bus.calls("batch", { "read" })
  bus.result("read", { result = "a part • café", full_tool_output_path = "/full-output.txt" })
  eq({ T.projection.tool_result_text(bus.state("c"), "read") }, { "a part • café", nil, "/full-output.txt" })
end

-- However little room there is, a long text keeps to it, and says so between its two ends.
do
  local text = "start" .. ("\u{2000}"):rep(40000) .. "end"
  for budget = 250, 1300 do
    local shown = model_context.render_tool_text_at_budget({ value = text }, budget)
    assert(#shown <= budget and utf8.len(shown) and shown:find("^start.*%[output truncated.*end$"), budget .. ": " .. shown)
  end
end

-- MAG can say how much room a result has, in bytes.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "calls", role = "assistant" })
  for _, id in ipairs { "text", "image", "error", "none" } do chat.call("calls", id) end
  chat.add("message_completed", { message_id = "calls" })
  for _, id in ipairs { "text", "image", "error", "none" } do
    chat.add("message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
    chat.add("message_completed", { message_id = "r:" .. id })
  end
  local cut, size = context_of_model.prepare_text(("large Ä字🜁 "):rep(10000))
  local image = { type = "media", media_type = "image/png", occurrence = "o" }
  local function result(id, value, budget)
    return "tool_result_recorded", { exchange_id = "x:" .. id, result = value, context_budget = budget,
      original_size = value == cut and size or nil }
  end
  chat.add(result("text", cut, 1000))
  chat.add(result("image", image))
  chat.add(result("none", "no room", 0))
  eq(select(2, T.projection.tool_result_text(chat.state(), "error")), "tool_result_not_settled")
  chat.add("tool_error_recorded", { exchange_id = "x:error", error = cut, original_size = size, context_budget = 500 })
  local messages = chat.context().messages
  local text, failure = messages[2].content, messages[4].content
  assert(#text <= 1000 and #text > 900 and utf8.len(text))
  assert(#failure <= 500 and #failure > 400 and utf8.len(failure) and failure:find("[tool error] ", 1, true) == 1)
  eq({ messages[3].content.occurrence, messages[5].content }, { "o", "" })
  eq(T.projection.tool_result_text(chat.state(), "text"), text)
  chat.reopens()
end
