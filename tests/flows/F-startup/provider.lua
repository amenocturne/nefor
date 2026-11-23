local mock = require("libs.mock-provider")
mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    if last and last.content == "Request a write" then
      return mock.tool_call("mag-apply", { file = "approval.mag", content = [[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("write", ShellScriptParams {
  script: "touch startup-write.txt", cwd: ".", timeout: Timeout.Seconds(5)
}))
]] })
    end
    if last and last.content == "Which model is running?" then
      return mock.text("Requested model: " .. tostring(request.model))
    end
    if last and last.content == "Start the example" then return mock.text("Startup turn answered.") end
    if last and last.content == "Resume the example" then
      for _, message in ipairs(request.messages) do
        if message.role == "assistant" and message.content == "Startup turn answered." then
          return mock.text("Startup follow-up recalled the prior answer.")
        end
      end
    end
    return mock.error("Unexpected startup fixture request")
  end,
}
