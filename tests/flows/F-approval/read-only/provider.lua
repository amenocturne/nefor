local mock = require('libs.mock-provider')
local worker = [=[
import agents.{}
import nefor.{TextAnswer, Toolset, ToolApprovalPolicy, compile_graph}
compile_graph(agents.agent<Unit, TextAnswer>("read-only-reviewer", agents.AgentConfig {
  system: "ReadOnly fixture task: %s",
  workflow_start: agents.start_workflows,
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["mag-apply"]},
}))
]=]
local probe = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("read-only-probe", ShellScriptParams {
  script: "%s",
  cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]
-- The attested ReadOnly classifier approves plain output and defers anything
-- it does not recognise; it has no deny verdict. A destructive command must
-- still never run, so those rows aim at a directory the launcher created.
local function command(task, marker)
  local verdict = task:match('%-(%a+)$')
  if verdict == 'allowed' then return "printf '%s\\\\n' " .. task end
  if verdict == 'destructive' then return 'rm -rf readonly-' .. task .. '-target' end
  return "printf '%s\\\\n' " .. task .. " > " .. marker .. "; cat " .. marker
end
local function decode(text)
  if type(text) == 'table' then return text end
  return (nefor.json.decode(text))
end

local function respond(request)
  local last = request.messages[#request.messages]
  local task
  for _, message in ipairs(request.messages) do
    if message.role == 'system' and type(message.content) == 'string' then
      task = message.content:match('ReadOnly fixture task: ([%a%-]+)') or task
    end
  end
  local output = last.role == 'user' and type(last.content) == 'string'
    and last.content:match('^%[mag_run%(run_name=[%a%-]+,.*\n%-%-%- output %-%-%-\n(.*)')
  local result = output and decode(output:match('^(.-)\n\n%-%-%- workflow %-%-%-') or output)
  if task then
    if last.role == 'user' and not output then
      if type(last.content) == 'string' and last.content:match('^%[mag_run%(') then
        return mock.error('Missing ReadOnly probe result: ' .. last.content)
      end
      local marker = 'readonly-' .. task .. '.txt'
      return mock.tool_call('mag-apply', {file = 'probe.mag', content = probe:format(command(task, marker))})
    end
    if output or (last.role == 'tool' and last.name == 'mag-apply') then
      local receipt = not output and decode(last.content)
      if receipt and receipt.status == 'executing' then return mock.text('Probe running') end
      if receipt and receipt.status == 'completed' then result = receipt.result end
      local value = result and result.value
      if value and value.termination.constructor == 'ProcessExited' and value.termination.value.code == 0 then
        return mock.text('ReadOnly ran ' .. value.stdout:gsub('%s+$', ''))
      end
      local text = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
      local reason = text:find('not shown to be read-only', 1, true) and 'uncertain'
        or text:find('forbidden by the command classifier', 1, true) and 'denied'
      if reason and text:find('your approval policy is ReadOnly', 1, true)
          and text:find('readonly-' .. task, 1, true) then
        return mock.text('ReadOnly refused ' .. task .. ': ' .. reason)
      end
      return mock.error('Unexpected worker tool result: ' .. text)
    end
  elseif last.role == 'user' and type(last.content) == 'string' then
    local row = last.content:match('^Check worker ([%a%-]+)$')
    if row then
      return mock.tool_call('mag-apply', {file = row .. '.mag', content = worker:format(row)})
    end
    if result and result.value and result.value.constructor == 'Ok' then
      return mock.text(result.value.value)
    end
  elseif last.role == 'tool' and last.name == 'mag-apply' then
    local receipt = decode(last.content)
    if receipt and receipt.status == 'executing' then return mock.text('Waiting for ReadOnly worker') end
    local worker_result = receipt and receipt.status == 'completed' and receipt.result and receipt.result.value
    if worker_result and worker_result.constructor == 'Ok' then return mock.text(worker_result.value) end
  end
  return mock.error('Unexpected ReadOnly fixture exchange: ' .. nefor.json.encode(last):sub(1, 1000))
end

mock.serve {pace_ms = 0, respond = respond}
