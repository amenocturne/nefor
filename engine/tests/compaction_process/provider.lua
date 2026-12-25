-- The options of a mock that plays a provider whose conversations can be shortened. CASE says
-- which story it tells, and DIR is where it writes what it was asked.
local mock = require("libs.mock-provider")

local FOREVER = 1000000000

local function witness(kind, body)
  local file = assert(io.open(DIR .. "/native.jsonl", "a"))
  file:write(nefor.json.encode { kind = kind, body = body }, "\n")
  file:close()
end

local function call(id, name, arguments) return { id = id, name = name, arguments = arguments } end

-- What the first notice of the turn says is `tokens` full, and what comes of it.
local function a_long_turn(count)
  if count == 1 then
    return mock.tool_calls({ call("probe", "self_compact") }, { tokens = CASE == "hard" and 95 or 65 })
  elseif CASE == "hard" then
    return mock.text("done")
  elseif count == 2 then
    if CASE == "partial" then return mock.error("later native round failed", { tokens = 70 }) end
    return mock.tool_calls { call("self1", "self_compact"), call("sibling", "echo"), call("self2", "self_compact") }
  end
  return mock.text("done")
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

local requests = 0

local function respond(request)
  requests = requests + 1
  witness("request", { count = requests, request = request })
  if CASE == "compile-pressure" then return under_pressure() end
  if CASE:match("^admission%-") then return mock.text("mock answer") end
  return a_long_turn(requests)
end

local function compact(request)
  witness("compact", request)
  if CASE == "cancel" then mock.sleep(FOREVER) end
  return mock.checkpoint { items = { { type = "compaction", encrypted_content = "opaque-native-test" } } }
end

return {
  respond = respond,
  compact = CASE ~= "unsupported" and compact or nil,
  model = "gpt-test",
  models = { "gpt-test" },
  context_windows = CASE == "missing" and {} or { ["gpt-test"] = 100 },
  chunk_codepoints = CASE == "compile-pressure" and 262 or nil,
}
