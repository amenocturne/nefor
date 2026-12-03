local mock = require("libs.mock-provider")
local seed = "Save the copper lantern"
local follow_up = "Polish the saved lantern"
local recall = "Recall the saved item"

mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    local users = {}
    for _, message in ipairs(request.messages) do
      if message.role == "user" then users[#users + 1] = message.content end
    end
    if #users == 1 and users[1] == seed then
      if last.content == seed then
        return mock.tool_call("read_file", { path = "notice-fixture/item.txt" })
      end
      if last.role == "tool" and tostring(last.content):find("witness lantern inventory", 1, true) then
        return mock.text("Saved item: copper lantern. Model: " .. request.model)
      end
    end
    if users[1] == seed and users[2] == follow_up then
      if #users == 2 and last.content == follow_up then
        return mock.text("Polished with model: " .. request.model)
      end
      if #users == 3 and last.content == recall then
        local cwd = (request.system or ""):match("## Working directory\n\n`([^`]+)`") or ""
        return mock.text("Recalled copper lantern once. Model: " .. request.model
          .. ". Origin: " .. (cwd:match("[^/]+$") or "missing"))
      end
    end
    return mock.error("Unexpected session history or tool result")
  end,
}
