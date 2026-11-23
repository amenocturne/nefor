local mock = require("libs.mock-provider")
local seed_prompt = "Save the copper lantern"
mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    local occurrences = 0
    for _, message in ipairs(request.messages) do
      if message.role == "user" and message.content == seed_prompt then occurrences = occurrences + 1 end
    end
    if last.content == seed_prompt then
      if occurrences ~= 1 then return mock.error("Seed prompt was submitted again") end
      return mock.text("Saved item: copper lantern. Model: " .. request.model)
    end
    if last.content == "Polish the saved lantern" and occurrences == 1 then
      return mock.text("Polished with model: " .. request.model)
    end
    if last.content == "Recall the saved item" and occurrences == 1 then
      local system = request.system or ""
      local origin = system:match("## Working directory\n\n`([^`]+)`") or ""
      return mock.text("Recalled copper lantern once. Model: " .. request.model .. ". Origin: " .. (origin:match("[^/]+$") or "missing"))
    end
    return mock.error("Unexpected session history or prompt")
  end,
}
