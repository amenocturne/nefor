local mock = require("libs.mock-provider")
local retained = ("p"):rep(64 * 1024) .. "\n\nFirst page saved."

-- What has to be said before each prompt, and the answer to it.
local prompts = {
  ["Keep the first page"] = { {}, retained },
  ["Write the old ending"] = { { "Keep the first page", retained }, "Original ending." },
  ["Write the old ending instead"] = { { "Keep the first page", retained }, "Revised ending." },
  ["Is this a new conversation?"] = { {}, "Nothing was said before." },
  ["Check the saved branch"] = {
    { "Keep the first page", retained, "Write the old ending instead", "Revised ending." },
    "Only the revised branch survived resume.",
  },
}

return {
  chunk_codepoints = #retained,
  respond = function(request)
    local said = {}
    for _, message in ipairs(request.messages) do
      if message.role == "user" or message.role == "assistant" then said[#said + 1] = message.content end
    end
    local before, answer = table.unpack(prompts[table.remove(said)] or {})
    if before and table.concat(said, "\0") == table.concat(before, "\0") then return mock.text(answer) end
    return mock.error("Unexpected rewind history or prompt")
  end,
}
