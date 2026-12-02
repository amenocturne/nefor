local mock = require("libs.mock-provider")
local call = "native-advertised-output"
mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "produce advertised output" then
    return mock.tool_calls({ { id = call, name = "read_file",
      arguments = { path = "inspection-input.txt", max_bytes = 32768 } } })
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
      local f = assert(io.open(phase .. "-inspection-preview.bin", "wb"))
      assert(f:write(message.content)); assert(f:close())
    end
  end
  assert(n == 1)
  if phase == "live" then
    -- Keep CLI open until the live engine has completed both inspections.
    for _ = 1, 150 do
      local f = io.open("inspection-unlinked.ready", "rb")
      if f then assert(f:close()); return mock.text("live preview received") end
      os.execute("sleep 0.02")
    end
    error("second native lookup did not finish")
  end
  return mock.text("cold preview received")
end }
