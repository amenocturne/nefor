-- One workflow that ends, and one that still runs when nefor is closed. In the reopened session the
-- agent asks for the state of the first.
local mock = require('libs.mock-provider')

local finished = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, node_named, script, *>}
let prepare = script("prepare", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(5)})
let publish = script("publish", ShellScriptParams {script: "printf published", cwd: ".", timeout: Timeout.Seconds(5)})
compile_graph(node_named("review", prepare *> publish))
]=]
local unfinished = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("held", ShellScriptParams {script: "sleep 90", cwd: ".", timeout: Timeout.Seconds(100)}))
]=]

return { respond = function(request)
  local last, run_id = request.messages[#request.messages], nil
  for _, message in ipairs(request.messages) do
    run_id = run_id or message.role == 'tool' and message.content:match('"run_id":"([^"]+)"')
  end
  if last.content == 'Run the first' then return mock.tool_call('mag-apply', { file = 'first.mag', content = finished }) end
  if last.content == 'Run the second' then return mock.tool_call('mag-apply', { file = 'second.mag', content = unfinished }) end
  if last.content == 'How did the first end?' then return mock.tool_call('mag-status', { run_id = run_id }) end
  if last.role == 'tool' and last.name == 'mag-status' then
    local status = nefor.json.decode(last.content)
    assert(status.active == false and status.run.run_name == 'first')
    return mock.text('The first ' .. status.run.terminal_status)
  end
  return mock.text('The first answered')
end }
