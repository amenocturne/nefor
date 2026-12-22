-- `Start <name>` runs a worker that starts one held workflow and answers at
-- once. Each request a worker makes is one line in worker-calls.txt.
local mock = require('libs.mock-provider')

local child = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("held", ShellScriptParams {
  script: "until test -f %s-release; do sleep 0.05; done; printf '%s output'",
  cwd: ".", timeout: Timeout.Seconds(60),
}))
]=]
local outer = [=[
import agents.{}
import nefor.{>>>, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, source}
let worker = agents.agent<String, TextAnswer>("worker", agents.AgentConfig {
  system: "FLOW_WAITING_WORKER %s.",
  workflow_start: agents.start_workflows,
  toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["mag-apply"]},
})
compile_graph(source("task", "Report what your workflow prints.") >>> worker)
]=]

local function executing(message)
  local receipt = message.role == 'tool' and message.name == 'mag-apply' and nefor.json.decode(message.content)
  return type(receipt) == 'table' and receipt.status == 'executing'
end

local function worker(name, last)
  local ended = last.role == 'user' and type(last.content) == 'string'
    and last.content:match('^%[mag_run%(run_name=([%w-]+),')
  local calls = assert(io.open('worker-calls.txt', 'a'))
  assert(calls:write(name, ' ', ended or last.role, '\n')); assert(calls:close())
  if ended then
    if not last.content:find(name .. ' output', 1, true) then return mock.error('Unexpected result: ' .. last.content) end
    return mock.text(name .. ' reports its workflow')
  elseif last.role == 'user' then
    return mock.tool_call('mag-apply', {file = name .. '-child.mag', content = child:format(name, name)})
  elseif executing(last) then
    return mock.text(name .. ' answers too early')
  end
  return mock.error('Unexpected worker request: ' .. nefor.json.encode(last))
end

mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  local name = (request.system or ''):match('FLOW_WAITING_WORKER (%w+)')
  if name then return worker(name, last) end
  if executing(last) then return mock.text('Started') end
  if last.role ~= 'user' then return mock.error('Unexpected lead request: ' .. nefor.json.encode(last)) end
  local start, release = last.content:match('^Start (%w+)$'), last.content:match('^Release (%w+)$')
  if start then return mock.tool_call('mag-apply', {file = start .. '.mag', content = outer:format(start)}) end
  if release then
    assert(io.open(release .. '-release', 'w')):close()
    return mock.text('Released')
  end
  if last.content == 'Hold the lead' then return mock.error('The held turn was not interrupted', {delay_ms = 60000}) end
  local output = last.content:match('^%[mag_run%(.*\n%-%-%- output %-%-%-\n([^\n]+)')
  if not output then return mock.error('Unexpected prompt: ' .. last.content) end
  return mock.text('Lead read: ' .. nefor.json.decode(output).value.value)
end}
