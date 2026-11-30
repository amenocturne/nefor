local mock = require("libs.mock-provider")
local size = 30000
local filler = "𝐀" -- Four UTF-8 bytes per terminal cell keep the popup scroll bounded.
local first_marker = "[output truncated: original 30043 bytes; omitted 5632 bytes at zero-based half-open range [18308, 23940). Full output is unavailable (no persisted output path).]"

local function path(i) return "settlement-input-" .. i .. ".txt" end
local function call_id(i) return "inspector-settlement-" .. i end
local function head(i) return "Inspector settlement head " .. i .. " · café" end
local function tail(i) return "Inspector settlement tail " .. i .. " · café" end

mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "Read the settlement batch" then
    local calls = {}
    for i = 1, 4 do
      local room = size - #head(i) - #tail(i) - 3
      local fixture = assert(io.open(path(i), "wb"))
      assert(fixture:write(head(i), "\n", filler:rep(room // #filler), ("x"):rep(room % #filler), "\n", tail(i), "\n"))
      assert(fixture:close())
      calls[i] = { id = call_id(i), name = "read_file", arguments = { path = path(i), max_bytes = size } }
    end
    return mock.tool_calls(calls)
  end

  assert(last.role == "tool", "expected a tool continuation")
  local count = 0
  for _, message in ipairs(request.messages) do
    if message.role == "tool" then
      count = count + 1
      assert(message.tool_call_id == call_id(count), "unexpected tool message order")
      assert(message.content:find(head(count), 1, true), "missing retained head")
      assert(message.content:find(tail(count), 1, true), "missing retained tail")
      assert(message.content:find(count == 1 and first_marker or "[output truncated:", 1, true),
        "missing expected omission marker")
      assert(os.remove(path(count)))
    end
  end
  assert(count == 4, "expected the whole tool batch")
  return mock.text("Settlement batch received")
end }
