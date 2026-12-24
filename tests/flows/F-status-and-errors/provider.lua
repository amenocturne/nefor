local mock = require("libs.mock-provider")
return {
  respond = function(request)
    local last = request.messages[#request.messages]
    if last.content == "Show a completed response" then
      return mock.text("Status fixture answered successfully.")
    end
    if last.content == "Trigger provider overload" then
      return mock.error("Mock provider overloaded; retry later.")
    end
    if last.content == "Trigger abnormal exit" then return mock.exit(77) end
    return mock.error("Unexpected status fixture request")
  end,
}
