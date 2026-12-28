-- Answers with everything the person has said, " / " between the messages.
local mock = require("mock")

return { respond = function(request)
  local said = {}
  for _, message in ipairs(request.messages) do
    if message.role == "user" then said[#said + 1] = message.content end
  end
  return mock.text(table.concat(said, " / "))
end }
