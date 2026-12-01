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
  script: "printf '%%s\\n' %s > %s; cat %s",
  cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]
local function decode(text)
  if type(text) == 'table' then return text end
  local ok, value = pcall(nefor.json.decode, text)
  if ok then return value end
end

local function respond(request)
  local last = request.messages[#request.messages]
  local task
  for _, message in ipairs(request.messages) do
    if message.role == 'system' and type(message.content) == 'string' then
      task = message.content:match('ReadOnly fixture task: ([%a%-]+)') or task
    end
  end
  if task then
    if last.role == 'user' then
      local marker = 'readonly-' .. task .. '.txt'
      return mock.tool_call('mag-apply', {file = 'probe.mag', content = probe:format(task, marker, marker)})
    end
    if last.role == 'tool' and last.name == 'mag-apply' then
      local receipt = decode(last.content)
      local value = receipt and receipt.status == 'completed' and receipt.result and receipt.result.value
      if value and value.termination.constructor == 'ProcessExited' and value.termination.value.code == 0 then
        return mock.text('ReadOnly ran ' .. value.stdout:gsub('%s+$', ''))
      end
      local text = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
      local reason = text:find('not shown to be read-only', 1, true) and 'uncertain'
        or text:find('forbidden by the command classifier', 1, true) and 'denied'
      if reason and text:find('your approval policy is ReadOnly', 1, true)
          and text:find('readonly-' .. task .. '.txt', 1, true) then
        return mock.text('ReadOnly refused ' .. task .. ': ' .. reason)
      end
      return mock.error('Unexpected worker tool result: ' .. text)
    end
  elseif last.role == 'user' and type(last.content) == 'string' then
    local row = last.content:match('^Check worker ([%a%-]+)$')
    if row then
      return mock.tool_call('mag-apply', {file = row .. '.mag', content = worker:format(row)})
    end
    local output = last.content:match('^%[mag_run%(run_name=[%a%-]+,.*\n%-%-%- output %-%-%-\n(.*)')
    if output then
      output = output:match('^(.-)\n\n%-%-%- workflow %-%-%-') or output
      local result = decode(output)
      if result and result.value and result.value.constructor == 'Ok' then
        return mock.text(result.value.value)
      end
    end
  elseif last.role == 'tool' and last.name == 'mag-apply' then
    local receipt = decode(last.content)
    if receipt and receipt.status == 'executing' then return mock.text('Waiting for ReadOnly worker') end
    local result = receipt and receipt.status == 'completed' and receipt.result and receipt.result.value
    if result and result.constructor == 'Ok' then return mock.text(result.value) end
  end
  return mock.error('Unexpected ReadOnly fixture exchange: ' .. nefor.json.encode(last):sub(1, 1000))
end

mock.serve {pace_ms = 0, respond = respond}
