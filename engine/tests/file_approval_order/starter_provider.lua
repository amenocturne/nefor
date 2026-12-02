local mock = require("libs.mock-provider")
local round = 0
return mock.serve { model = "mock-model", respond = function(request)
  round = round + 1
  if round == 1 then
    return mock.tool_call("write_file", { path = "edited.txt", old_string = "seed", new_string = "unapproved" }, "write-occurrence")
  end
  local f = assert(io.open("file-loss-feedback.json", "w"))
  assert(f:write(nefor.json.encode(request.messages))); assert(f:close())
  return mock.text("done")
end }
