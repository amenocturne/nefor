-- The options of a mock that plays a provider whose conversations can be shortened. CASE says
-- which story it tells, and DIR is where it writes what it was asked.
local mock = require("libs.mock-provider")

local FRESH_PROMPT = "Human input after cancelling automatic compaction"
local FRESH_CHECKPOINT = "fresh-authored-compaction-for-human-prompt"
local FOREVER = 1000000000

local function witness(kind, body)
  local file = assert(io.open(DIR .. "/native.jsonl", "a"))
  file:write(nefor.json.encode { kind = kind, body = body }, "\n")
  file:close()
end

local function call(id, name, arguments) return { id = id, name = name, arguments = arguments } end

-- A worker takes note of a notice in its context before the answer to it is over. No
-- service answers fast enough to be first, but this one would be.
local noticed = false
nefor.bus.on_event("conversation.context.notice.bind", function() noticed = true end)
local function until_noticed()
  local deadline = os.time() + 15
  while not noticed do
    assert(os.time() < deadline, "nobody took note of the notice")
    mock.sleep(5)
  end
end

-- What the first notice of the graph says is `tokens` full, and what comes of it.
local function a_worker(count)
  if count == 1 then
    return mock.tool_calls({ call("probe", "self_compact") }, { tokens = CASE == "hard" and 95 or 65 })
  elseif CASE == "hard" then
    return mock.text("done")
  elseif count == 2 then
    if CASE ~= "disabled" and CASE ~= "unsupported" then until_noticed() end
    if CASE == "partial" then return mock.error("later native round failed", { tokens = 70 }) end
    return mock.tool_calls { call("self1", "self_compact"), call("sibling", "echo"), call("self2", "self_compact") }
  elseif CASE == "structured" or CASE == "dynamic" then
    if count == 3 then
      return mock.tool_call("write_output",
        { new_string = CASE == "dynamic" and '["item"]' or '{"answer":"done"}', validate = true })
    elseif count == 4 then
      return mock.tool_call("submit_output")
    end
  end
  return mock.text("done")
end

local function after_a_cancel(count, request)
  if count == 1 then return mock.text("seed answer", { tokens = 95 }) end
  if count > 2 then return mock.error("cancelled compaction unexpectedly restarted an old generation") end
  local checkpoint = request.shortened and request.shortened.checkpoint
  if not checkpoint or checkpoint.artifact.items[1].encrypted_content ~= FRESH_CHECKPOINT then
    return mock.error("fresh human prompt did not reach the native provider via its new checkpoint")
  end
  return mock.text("Fresh answer after hard-compaction cancellation")
end

local function a_batch(count)
  if count ~= 2 then return mock.text("mock answer") end
  return mock.tool_calls { call("first", "echo"), call("second", "echo"), call("rejected", "not_in_scope") }
end

local function under_pressure()
  local deadline = os.time() + 15
  repeat
    local release = io.open(DIR .. "/stream-provider", "r")
    if release then release:close(); break end
    assert(os.time() < deadline, "compiler did not open the project FIFO")
    mock.sleep(10)
  until false
  local lines = {}
  for i = 1, 300 do lines[i] = string.format("%04d:", i) .. string.rep("x", 256) .. "\n" end
  return mock.text(table.concat(lines))
end

local requests, compactions = 0, 0

local function respond(request)
  requests = requests + 1
  witness("request", { count = requests, request = request })
  if CASE == "compile-pressure" then return under_pressure() end
  if CASE == "authored-cancel" then return after_a_cancel(requests, request) end
  if CASE == "tool-batch" then return a_batch(requests) end
  if CASE:match("^admission%-") or CASE == "seeded-session" or CASE:match("^resume%-") then
    return mock.text(RESUME_ANSWERS and assert(RESUME_ANSWERS[requests]) or "mock answer")
  end
  return a_worker(requests)
end

local function compact(request)
  witness("compact", request)
  compactions = compactions + 1
  if CASE == "cancel" or (CASE == "authored-cancel" and compactions == 1) then mock.sleep(FOREVER) end
  local latest_user
  for _, message in ipairs(request.messages) do
    if message.role == "user" then latest_user = message.content end
  end
  return mock.checkpoint { items = { { type = "compaction",
    encrypted_content = latest_user == FRESH_PROMPT and FRESH_CHECKPOINT or "opaque-native-test" } } }
end

return {
  respond = respond,
  compact = CASE ~= "unsupported" and compact or nil,
  model = "gpt-test",
  models = { "gpt-test", CASE == "tool-batch" and "gpt-changed" or nil },
  context_windows = CASE == "missing" and {} or { ["gpt-test"] = 100, ["gpt-changed"] = 100 },
  chunk_codepoints = CASE == "compile-pressure" and 262 or nil,
}
