local mock = require("libs.mock-provider")
local call = "long-output"
return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "produce advertised output" then
    return mock.tool_calls({ { id = call, name = "read_file",
      arguments = { path = "long-output.txt", max_bytes = 32768 } } })
  end
  local phase
  if last.role == "tool" and last.tool_call_id == call then phase = "live"
  elseif last.role == "user" and last.content == "use the saved preview" then phase = "cold"
  else error("unexpected fixture request") end
  local n = 0
  for _, message in ipairs(request.messages) do
    if message.role == "tool" then
      n = n + 1
      assert(message.tool_call_id == call and type(message.content) == "string")
      assert(message.content:find("visible-artifact-prefix", 1, true))
      assert(not message.content:find("only-in-dump-tail", 1, true))
      local f = assert(io.open(phase .. "-preview.bin", "wb"))
      assert(f:write(message.content)); assert(f:close())
    end
  end
  assert(n == 1)
  return mock.text(phase .. " preview received")
end }
