local mock = require("libs.mock-provider")
local retained = ("p"):rep(1536 * 1024) .. "\n\nFirst page saved."
mock.serve {
  chunk_codepoints = #retained,
  respond = function(request)
    local last = request.messages[#request.messages].content
    if last == "Keep the first page" then return mock.text(retained) end

    if last == "Write the old ending" or last == "Write the old ending instead" or last == "Check the saved branch" then
      local users, assistants = {}, {}
      for _, message in ipairs(request.messages) do
        if message.role == "user" then users[#users + 1] = message.content end
        if message.role == "assistant" then assistants[#assistants + 1] = message.content end
      end
      if last == "Write the old ending" and #users == 2 and users[1] == "Keep the first page"
          and #assistants == 1 and assistants[1] == retained then return mock.text("Original ending.") end
      if last == "Write the old ending instead" and #users == 2 and users[1] == "Keep the first page"
          and #assistants == 1 and assistants[1] == retained then return mock.text("Revised ending.") end
      if last == "Check the saved branch" and #users == 3 and users[1] == "Keep the first page"
          and users[2] == "Write the old ending instead" and #assistants == 2
          and assistants[1] == retained and assistants[2] == "Revised ending." then
        return mock.text("Only the revised branch survived resume.")
      end
    end
    return mock.error("Unexpected rewind history or prompt")
  end,
}
