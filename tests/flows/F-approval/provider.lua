local mock = require('libs.mock-provider')
local program = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("write-approval-probe", ShellScriptParams {
  script: "printf '%%s\\n' amber > %s; cat %s",
  cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]
mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == 'user' and type(last.content) == 'string' then
    if last.content == 'Verify refused workflow did not write' then
      return mock.tool_call('read_file', {path = 'approval-deny.txt'})
    end
    local variant = last.content:match('^Review workflow ([%a%-]+)$')
    local assessment = variant and variant:match('^%a+%-(%a+)$')
    if variant == 'deny' or variant == 'allow' or variant == 'failure'
        or assessment == 'allowed' or assessment == 'uncertain' or assessment == 'denied' then
      local marker = 'approval-' .. variant .. '.txt'
      return mock.tool_call('mag-apply', {file = variant .. '.mag', content = program:format(marker, marker)})
    end
  end
  if last.role == 'tool' and last.name == 'read_file' then
    local result = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    return mock.text('Refusal read-back: ' .. result)
  end
  if last.role == 'tool' and last.name == 'mag-apply' then
    local text = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    local ok, receipt = pcall(nefor.json.decode, text)
    if ok and type(receipt) == 'table' and receipt.status == 'completed' then
      local result = receipt.result and receipt.result.value
      if result and result.termination.constructor == 'ProcessExited' and result.termination.value.code == 0 then
        return mock.text('Workflow wrote: ' .. result.stdout)
      end
    end
    return mock.text('Workflow review returned: ' .. text)
  end
  return mock.error('Unexpected request in approval fixture')
end}
