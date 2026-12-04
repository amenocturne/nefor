local mock = require("libs.mock-provider")
local file = "authored.mag"
local program = os.getenv("NEFOR_TEST_AUTHORED_MAG")

mock.serve { respond = function(request)
  local results = {}
  for _, message in ipairs(request.messages) do
    if message.role == "user" then results = {} end
    if message.role == "tool" then
      local content = message.content
      results[#results + 1] = type(content) == "string" and content or nefor.json.encode(content)
    end
  end
  if program then
    if #results == 0 then return mock.tool_call("mag-write-file", { file = file, new_string = program }) end
  else
    if #results == 0 then return mock.tool_call("mag-preview", { file = file }) end
    if #results == 1 then return mock.tool_call("mag-apply", { file = file }) end
  end
  return mock.text(table.concat(results, "\n---\n"))
end }
