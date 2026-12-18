local mock = require('libs.mock-provider')
local program = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("write-approval-probe", ShellScriptParams {
  script: "%s",
  cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]
-- The attested classifier decides from the command itself (Q12a), so each
-- assessment uses a harmless command real da gives that verdict: plain output
-- is allowed, a file write is uncertain, a recursive delete of a missing
-- directory is denied.
local function command(variant, assessment)
  local marker = 'approval-' .. variant .. '.txt'
  if variant == 'safe-allowed' then return "printf '%s\\\\n' jade" end
  if assessment == 'allowed' then return "printf '%s\\\\n' amber" end
  if assessment == 'denied' then
    return "rm -rf approval-" .. variant .. "-absent; printf '%s\\\\n' amber"
  end
  return "printf '%s\\\\n' amber > " .. marker .. "; cat " .. marker
end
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
      return mock.tool_call('mag-apply', {file = variant .. '.mag', content = program:format(command(variant, assessment))})
    end
  end
  if last.role == 'tool' and last.name == 'read_file' then
    local result = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    return mock.text('Refusal read-back: ' .. result)
  end
  if last.role == 'tool' and (last.name == 'mag-apply' or last.name == 'mag-await') then
    local text = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    local ok, receipt = pcall(nefor.json.decode, text)
    -- A run that outlasts the tool's synchronous window answers with an
    -- acknowledgment and delivers its result later; wait for it so a slow
    -- machine takes the same path as a fast one.
    if last.name == 'mag-apply' and ok and type(receipt) == 'table' and receipt.status == 'executing' then
      return mock.tool_call('mag-await', {run_id = receipt.run_id})
    end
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
