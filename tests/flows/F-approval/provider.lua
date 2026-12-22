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
local function answer(result)
  local value = result and result.value
  if value and value.termination.constructor == 'ProcessExited' and value.termination.value.code == 0 then
    return mock.text('Workflow wrote: ' .. value.stdout)
  end
  return mock.error('Unexpected approval workflow result: ' .. nefor.json.encode(result))
end
mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == 'user' and type(last.content) == 'string' then
    local output = last.content:match('^%[mag_run%(run_name=[%a%-]+,.*\n%-%-%- output %-%-%-\n(.*)')
    if output then
      return answer(nefor.json.decode(output:match('^(.-)\n\n%-%-%- workflow %-%-%-') or output))
    end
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
  if last.role == 'tool' and last.name == 'mag-apply' then
    local text = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    local receipt = text:match('^%s*{') and nefor.json.decode(text)
    if receipt and receipt.status == 'executing' then return mock.text('Workflow running') end
    if receipt and receipt.status == 'completed' then return answer(receipt.result) end
    return mock.text('Workflow review returned: ' .. text)
  end
  return mock.error('Unexpected request in approval fixture')
end}
