local mock = require('libs.mock-provider')
local graph = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("pending-approval-probe", ShellScriptParams {
  script:"printf 'not approved' > approval-cancel-must-stay-absent", cwd:".", timeout:Timeout.Seconds(5),
}))
]=]
mock.serve {respond = function(request)
  local last = request.messages[#request.messages]
  local f = assert(io.open('approval-provider-calls.txt', 'a'))
  assert(f:write(last.role, ':', tostring(last.content), '\n')); assert(f:close())
  if last.role == 'user' and last.content == 'Stop pending approval' then
    return mock.tool_call('mag-apply', {file = 'approval-cancel.mag', content = graph})
  end
  if last.role == 'user' and last.content == 'Fresh input after approval cancellation' then
    return mock.text('Fresh input answered after approval cancellation')
  end
  return mock.error('Cancelled approval unexpectedly caused a provider request')
end}
