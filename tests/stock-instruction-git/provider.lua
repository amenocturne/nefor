local mock = require("libs.mock-provider")
local function respond(request)
  local count = 0
  for _, message in ipairs(request.messages) do
    if message.role == "tool" then
      count = count + 1
      local value = nefor.json.encode(message.content)
      local expected = count == 1 and "linked file payload" or "AGENTS.md"
      if not value:find(expected, 1, true) then return mock.error("Unexpected tool result: " .. value) end
    end
  end
  if count == 0 then return mock.tool_call("read_file", { path = assert(os.getenv("FIXTURE_LINKED_FILE")) }) end
  if count == 1 then
    return mock.tool_call("discover_instruction_files", { path = assert(os.getenv("FIXTURE_LINKED_DIR")), scope = "subfolders" })
  end
  return mock.text("Stock managed instruction scope settled")
end
mock.serve { respond = respond, pace_ms = 0 }
