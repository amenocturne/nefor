local mock = require("mock")
local retained = ("p"):rep(64 * 1024) .. "\n\nFirst page saved."

-- What has to be said before each prompt, and the answer to it.
---@type table<string, [string[], string]>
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
    local prompt = prompts[table.remove(said)]
    if prompt and table.concat(said, "\0") == table.concat(prompt[1], "\0") then return mock.text(prompt[2]) end
    return mock.error("Unexpected rewind history or prompt")
  end,
}
