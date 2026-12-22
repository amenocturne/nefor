local mock = require("libs.mock-provider")
local file = "authored.mag"
local program = os.getenv("NEFOR_TEST_AUTHORED_MAG")

mock.serve { respond = function(request)
  local results = {}
  for _, message in ipairs(request.messages) do
    -- A finished run reports as a new user turn; it continues the same exchange.
    local late = message.role == "user" and type(message.content) == "string"
      and message.content:find("[mag_run(", 1, true)
    if message.role == "user" and not late then results = {} end
    if message.role == "tool" then
      local content = message.content
      local text = type(content) == "string" and content or nefor.json.encode(content)
      results[#results + 1] = text
    elseif late then
      results[#results] = message.content
    end
  end
  local last = request.messages[#request.messages]
  if last.name == "mag-apply" and results[#results]:match('"status"%s*:%s*"executing"') then
    return mock.text("Submitted.")
  end
  if program then
    if #results == 0 then return mock.tool_call("mag-write-file", { file = file, new_string = program }) end
  else
    if #results == 0 then return mock.tool_call("mag-preview", { file = file }) end
    if #results == 1 then return mock.tool_call("mag-apply", { file = file }) end
  end
  return mock.text(table.concat(results, "\n---\n"))
end }
