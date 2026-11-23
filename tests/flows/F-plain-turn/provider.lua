local mock = require("libs.mock-provider")
mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    if last.role == "tool" then
      if tostring(last.content):find("ARCTIC POSTCARD", 1, true) then
        return mock.text("Final answer: ARCTIC POSTCARD.")
      end
      return mock.error("Could not read the postcard")
    end
    local phrase = type(last.content) == "string" and last.content:match("^Remember this phrase: (.+)$")
    if phrase then return mock.text("★ Phrase stored for this conversation.") end
    if last.content == "What phrase did I give you?" then
      for _, message in ipairs(request.messages) do
        local remembered = message.role == "user" and type(message.content) == "string"
          and message.content:match("^Remember this phrase: (.+)$")
        if remembered then return mock.text("The phrase was " .. remembered .. ".") end
      end
    end
    if last.content == "Read the postcard" then
      return mock.tool_call("read_file", { path = "postcard.txt" }, { text = "Reading the postcard now." })
    end
    return mock.error("Unexpected plain-turn fixture request")
  end,
}
