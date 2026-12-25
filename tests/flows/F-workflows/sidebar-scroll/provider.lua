-- A workflow of twenty steps, the first of which doesn't end.
local mock = require("libs.mock-provider")
local steps = {}
for i = 1, 20 do
  steps[i] = ('script("step-%02d", ShellScriptParams {script: "sleep 60", cwd: ".", timeout: Timeout.Unlimited})'):format(i)
end
local source = "import nefor.{*>, ShellScriptParams, Timeout, compile_graph, script}\n"
  .. "compile_graph(" .. table.concat(steps, " *>\n  ") .. ")\n"

return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" then return mock.tool_call("mag-apply", { file = "steps.mag", content = source }) end
  return mock.text("Started")
end }
