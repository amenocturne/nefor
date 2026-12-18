local mock = require("libs.mock-provider")

-- The harness classifier defers scripts that contain touch.
local program = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}

compile_graph(script("leave-marker", ShellScriptParams {
  script: "touch uncertain-marker.txt", cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]

mock.serve { pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "file" then
    return mock.tool_call("write_file", { path = "uncertain-marker.txt", new_string = "ordinary write" })
  end
  if last.role == "user" and last.content == "workflow" then
    return mock.tool_call("mag-apply", { file = "uncertain.mag", content = program })
  end
  if last.role == "tool" and (last.name == "mag-apply" or last.name == "write_file") then
    return mock.text(type(last.content) == "string" and last.content or nefor.json.encode(last.content))
  end
  -- A run that outlasts the tool's synchronous window answers with an
  -- acknowledgment and reports its result later as a new turn; finish that turn
  -- so a slow machine takes the same path as a fast one.
  if last.role == "user" and type(last.content) == "string" and last.content:find("[mag_run(", 1, true) then
    return mock.text("The workflow finished")
  end
  return mock.error("Unexpected request in uncertain call fixture")
end }
