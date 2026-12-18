local mock = require("libs.mock-provider")
local file = "authored.mag"
local program = os.getenv("NEFOR_TEST_AUTHORED_MAG")

mock.serve { respond = function(request)
  local results = {}
  for _, message in ipairs(request.messages) do
    -- A finished run reports as a new user turn; it continues the same exchange.
    local late = message.role == "user" and type(message.content) == "string"
      and message.content:find("[mag_run(", 1, true)
    if message.role == "user" and not late then results = {} end
    if message.role == "tool" then
      local content = message.content
      local text = type(content) == "string" and content or nefor.json.encode(content)
      -- An awaited run's result replaces the acknowledgment it followed.
      if message.name == "mag-await" then results[#results] = text else results[#results + 1] = text end
    end
  end
  local last = request.messages[#request.messages]
  if last.role == "tool" and last.name == "mag-apply" then
    -- A run that outlasts the tool's synchronous window answers with an
    -- acknowledgment and delivers its result later; wait for it so a slow
    -- machine takes the same path as a fast one.
    local ok, receipt = pcall(nefor.json.decode, results[#results])
    if ok and type(receipt) == "table" and receipt.status == "executing" then
      return mock.tool_call("mag-await", { run_id = receipt.run_id })
    end
  end
  if program then
    if #results == 0 then return mock.tool_call("mag-write-file", { file = file, new_string = program }) end
  else
    if #results == 0 then return mock.tool_call("mag-preview", { file = file }) end
    if #results == 1 then return mock.tool_call("mag-apply", { file = file }) end
  end
  return mock.text(table.concat(results, "\n---\n"))
end }
