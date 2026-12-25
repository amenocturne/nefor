-- Makes the tool calls that the last prompt lists, one after the other, and answers with the
-- list of their results: `[{"name": "read_file", "arguments": {"path": "a.txt"}}]`.
local mock = require("libs.mock-provider")

return { respond = function(request)
  local calls, results
  for _, message in ipairs(request.messages) do
    local text = type(message.content) == "string" and message.content or nefor.json.encode(message.content)
    if message.role == "tool" then
      results[#results + 1] = text
    elseif message.role == "user" then
      -- A workflow that takes longer than its call reports later, as a message.
      if text:find("[mag_run(", 1, true) then results[#results] = text
      else calls, results = nefor.json.decode(text), {} end
    end
  end
  if #results > 0 and results[#results]:find('"status"%s*:%s*"executing"') then return mock.text("It runs.") end
  local call = calls[#results + 1]
  if call then
    -- The mock would count from one again in a session that is opened again.
    return mock.tool_calls { { id = "call-" .. #request.messages, name = call.name, arguments = call.arguments } }
  end
  return mock.text(nefor.json.encode(results))
end }
