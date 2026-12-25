local mock = require("libs.mock-provider")

return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.content == "Read my notes" then
    return mock.tool_calls { { name = "read_file", arguments = { path = "notes.txt" } } }
  end
  return mock.text(last.role == "tool" and "I was told: " .. last.content or "All is well again.")
end }
