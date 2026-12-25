local mock = require("libs.mock-provider")
return {
  respond = function(request)
    local last = request.messages[#request.messages]
    if last.content == "Show a completed response" then
      return mock.text("Status fixture answered successfully.")
    end
    if last.content == "Tell a story" then
      return mock.text("Once upon a time there was a whale. The end.", {
        broken_off = "Once upon a time there lived a cat",
        retry_ms = 2000,
        hold = function() mock.sleep(2000) end,
      })
    end
    if last.content == "Trigger provider overload" then
      return mock.error("Mock provider overloaded; retry later.", { passing = true })
    end
    if last.content == "Trigger abnormal exit" then return mock.exit(77) end
    return mock.error("Unexpected status fixture request")
  end,
}
