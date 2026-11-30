local mock = require("libs.mock-provider")
local call_id = "fixture-canonical-tool"

mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "call fixture tool" then
    local calls = {}
    for i = 1, 4 do
      calls[i] = { id = call_id .. i, name = "read_file",
        arguments = { path = "settlement-input-" .. i .. ".txt", max_bytes = 30000 } }
    end
    return mock.tool_calls(calls)
  end
  local phase
  if last.role == "tool" and last.tool_call_id == call_id .. "4" then phase = "live"
  elseif last.role == "user" and last.content == "inspect resumed tool history" then phase = "resumed"
  else error("unexpected fixture request") end

  local seen = 0
  for _, message in ipairs(request.messages) do
    if message.role == "tool" then
      seen = seen + 1
      assert(message.tool_call_id == call_id .. seen, "unexpected tool message identity/order")
      local content = message.content
      assert(type(content) == "string" and content:find("[output truncated:", 1, true),
        phase .. ": expected a bounded tool message")
      local file = assert(io.open(phase .. "-tool-" .. seen .. ".bin", "wb"))
      assert(file:write(content))
      assert(file:close())
    end
  end
  assert(seen == 4, "expected all four results")
  return mock.text(phase .. " tool result received")
end }
