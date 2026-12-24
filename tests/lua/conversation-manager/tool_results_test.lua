-- What the model reads of its tools' results, and what the inspector shows of them.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local protocol = require("nefor.conversation_protocol")
local model_context = require("libs.model-context")
local eq = T.eq

local function manager()
  local replies = {}
  local bus = T.bus { inspector_transport = {
    take_request = function(_, message) return message.body.request end,
    publish_reply = function(reply) replies[#replies + 1] = reply end,
  } }

  -- The text that the inspector gets for a call, or why it gets none.
  function bus.look(call_id, id)
    local said = #replies
    bus.send(protocol.inspector_request_pending { request = protocol.tool_result_request {
      request_id = "look", conversation_id = id or "c", tool_call_id = call_id } })
    eq(#replies, said + 1)
    local reply = replies[#replies]
    eq({ reply.request_id, reply.tool_call_id }, { "look", call_id })
    return reply.text or reply.error.code, reply.full_tool_output_unavailable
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

  -- What the chat hears when a result comes, and when its message is finished.
  function bus.result(id, fields, kind, image_append_id)
    bus.add("c", "message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
    fields.exchange_id, fields.allocation = "x:" .. id, "continuation"
    local came = bus.add("c", kind or "tool_result_recorded", fields, image_append_id)
    return came, bus.add("c", "message_completed", { message_id = "r:" .. id })
  end

  bus.create("c")
  return bus
end

-- The results of one answer share the room there is. How much each gets is known
-- once all are in, whatever order they come in.
do
  local bus = manager()
  bus.calls("batch", { "first", "second", "third", "last", "small" })
  eq(bus.look("first"), "tool_result_not_settled")
  local cut, size = model_context.prepare_text(("a"):rep(model_context.ITEM_LIMIT + 1000))
  local long = { result = cut, original_size = size, output_path = "full-output" }
  local came = bus.result("last", T.domain.copy(long))
  eq({ came.exchange.tool_call_id, came.exchange.status, came.exchange.result, came.context_message_updates }, { "last", "result" })
  eq(bus.look("last"), "tool_result_not_settled")
  bus.result("small", { result = "s", original_size = 1 })
  for _, id in ipairs { "third", "second", "first" } do bus.result(id, T.domain.copy(long)) end

  local share = (model_context.TURN_LIMIT - 1) // 4
  assert((model_context.TURN_LIMIT - 1) % 4 ~= 0, "one of them gets a byte more")
  local first, last = bus.look("first"), bus.look("last")
  eq(last, model_context._render(cut, share, "full-output", size))
  eq(first, model_context._render(cut, share + 1, "full-output", size))
  assert(last:find("Full output: full-output", 1, true))
  eq(bus.look("small"), "s")
  local context = bus.reader:context("c")
  eq({ context.messages[2].content, context.messages[6].content }, { last, first }, "the model reads the same")

  bus.create("other")
  eq({ bus.look("last", "other"), bus.look("x:last"), bus.look("last", "absent"), bus.look("last", "") },
    { "tool_call_not_found", "tool_call_not_found", "conversation_not_found", "invalid_tool_result_request" })
  local said = #bus.said
  bus.send(protocol.tool_result_request { request_id = "public", conversation_id = "c", tool_call_id = "first" })
  eq(#bus.said, said, "a result isn't sent over the bus again")

  local request = { request_id = "compact", provider = "p", model = "m", epoch_id = context.policy_state.epoch_id,
    history_id = context.history_id, context_watermark = context.watermark, history_cutoff = context.history_length, trigger = "manual" }
  bus.add("c", "context_compaction_requested", request)
  request.checkpoint = { provider = "p", model = "m", format = "test", artifact = {} }
  request.compatibility = { provider = "p", model = "m", format = "test" }
  bus.add("c", "context_compaction_completed", request)
  eq(#bus.reader:context("c").tail_messages, 0)
  eq({ bus.look("first"), bus.look("last") }, { first, last })
end

-- An image, an error and an empty text are three different results.
do
  local bus = manager()
  bus.calls("batch", { "image", "error", "empty" })
  local _, image = bus.result("image", { result = { type = "media", media_type = "image/png", data = "YQ==" } }, nil, "image")
  eq({ image.message.content, image.message.tool_image_media_type }, {}, "not before the others are in")
  bus.result("error", { error = "failed", error_format = "prefixed" }, "tool_error_recorded")
  local came, empty = bus.result("empty", { result = "" })
  local shown
  for _, message in ipairs(came.context_message_updates) do
    if message.tool_call_id == "image" then shown = message end
  end
  eq({ shown.tool_image_media_type, #shown.structured, shown.content }, { "image/png", 0 })
  eq({ empty.message.content == nil, empty.message.tool_text_ref ~= nil }, { true, true }, "a finished text is named, not sent")
  eq({ bus.look("image"), bus.look("error"), bus.look("empty") },
    { "unsupported_tool_result_text", "[tool error] failed", "" })

  -- A call that is still being written can carry the id of a finished one.
  bus.add("c", "message_started", { message_id = "next", role = "assistant" })
  bus.add("c", "tool_exchange_started", { message_id = "next", exchange_id = "new", tool_call_id = "error" })
  eq(bus.look("error"), "tool_result_ambiguous")
end

-- The full output is on disk, until somebody deletes it.
do
  local path = nefor.fs.data_root() .. "/full-output.txt"
  local file = assert(io.open(path, "wb"))
  file:write("the whole output"); file:close()
  local bus = manager()
  bus.calls("batch", { "read" })
  bus.result("read", { result = "a part • café", full_tool_output_path = path })
  local text, gone = bus.look("read")
  eq({ text, gone }, { "a part • café" })
  assert(os.remove(path))
  text, gone = bus.look("read")
  eq({ text, gone }, { "a part • café", true })
end

-- MAG can say how much room a result has. It counts in bytes, up to the limit of
-- one result, and only for text.
do
  local chat = T.chat()
  chat.add("message_started", { message_id = "calls", role = "assistant" })
  for _, id in ipairs { "text", "image", "error", "none" } do chat.call("calls", id) end
  chat.add("message_completed", { message_id = "calls" })
  for _, id in ipairs { "text", "image", "error", "none" } do
    chat.add("message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
    chat.add("message_completed", { message_id = "r:" .. id })
  end
  local cut, size = model_context.prepare_text(("large Ä字🜁 "):rep(10000))
  local image = { type = "media", media_type = "image/png", occurrence = "o" }
  local function result(id, value, budget, allocation)
    return "tool_result_recorded", { exchange_id = "x:" .. id, result = value, context_budget = budget,
      allocation = allocation or "continuation", original_size = value == cut and size or nil }
  end
  for _, budget in ipairs { -1, 0.5, model_context.ITEM_LIMIT + 1, "1" } do
    chat.refuses("invalid_tool_context_budget", result("text", "text", budget))
  end
  chat.refuses("invalid_tool_context_budget", result("image", image, 1))
  local kind, fields = result("text", "text", 1)
  fields.allocation = nil
  chat.refuses("invalid_tool_context_budget", kind, fields)

  chat.add(result("text", cut, 1000))
  chat.add(result("image", image))
  chat.add(result("none", "no room", 0))
  eq(select(2, T.projection.tool_result_text(chat.state(), "text")), "tool_result_not_settled")
  chat.add("tool_error_recorded", { exchange_id = "x:error", error = cut, error_format = "prefixed", original_size = size,
    allocation = "continuation", context_budget = 500 })
  local messages = chat.context { view = "history" }.messages
  local text, failure = messages[2].content, messages[4].content
  assert(#text <= 1000 and #text > 900 and utf8.len(text))
  assert(#failure <= 500 and #failure > 400 and utf8.len(failure) and failure:find("[tool error] ", 1, true) == 1)
  eq({ messages[3].content.occurrence, messages[5].content }, { "o", "" })
  eq(T.projection.tool_result_text(chat.state(), "text"), text)
  chat.reopens()
end
