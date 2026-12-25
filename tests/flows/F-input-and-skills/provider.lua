local mock = require('libs.mock-provider')
local worker_source = [=[
import agents.{}
import nefor.{>>>, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, source}

type Task {prompt: String}
let worker = agents.agent<Task, TextAnswer>("worker", agents.AgentConfig {
  system: "PROJECT_SKILLS_WORKER",
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["read_file"]},
})
compile_graph(source("task", Task {prompt: "Check project A"}) >>> worker)
]=]

local function contains(text, token)
  return type(text) == 'string' and text:find(token, 1, true) ~= nil
end
local function is_notice(message)
  if message.role ~= 'system' or type(message.content) ~= 'string' then return end
  local root, name = message.content:match('^Project skills for (.-): ([%w-]+)%.')
  if root then return root:match('[^/]+$') .. ':' .. name end
end

local lead_reads = {
  {'initial.txt', 'launch-site payload'},
  {'project-a/sub/first.txt', 'alpha first payload'},
  {'project-a/other/second.txt', 'alpha second payload'},
  {'project-b/sub/first.txt', 'beta first payload'},
}
local worker_reads = {lead_reads[2], lead_reads[3]}
local function respond(request)
  local last = request.messages[#request.messages]
  local worker = contains(request.system, 'PROJECT_SKILLS_WORKER')
  if not worker and last.role == 'user' and contains(last.content, 'Inspect attachment') then
    local body = last.content:match('(polar %a+ petals)')
    if body then return mock.text('Received petals: ' .. body) end
    return mock.error('Attachment text was not inlined')
  end
  local reads, notices = 0, {}
  local plan = worker and worker_reads or lead_reads
  local raw = nefor.json.encode(request.messages)
  if not worker and not contains(raw, 'Check project skill announcements') then
    return mock.error('Unexpected request in skills fixture')
  end
  if contains(raw, 'Local instruction files available') then return mock.error('Obsolete instruction notice present') end
  if not contains(raw, 'startup-probe') or not contains(raw, 'global-probe') then
    return mock.error('Configured skill names missing')
  end
  for _, message in ipairs(request.messages) do
    if message.role == 'tool' and message.name == 'read_file' then
      reads = reads + 1
      if not plan[reads] or not contains(nefor.json.encode(message.content), plan[reads][2]) then
        return mock.error('Unexpected file contents for read ' .. reads)
      end
    end
    local notice = is_notice(message)
    if notice then notices[#notices + 1] = notice end
  end
  local applied = last.role == 'tool' and last.name == 'mag-apply'
  local worker_finished = last.role == 'user' and contains(last.content, '[mag_run(run_name=skills-worker,')
  local want = reads >= (worker and 1 or 2) and 'project-a:alpha-probe' or ''
  if not worker and reads == 4 then want = want .. ',project-b:beta-probe' end
  if table.concat(notices, ',') ~= want then
    return mock.error(('Expected notice [%s] after %d reads, got [%s]'):format(want, reads, table.concat(notices, ',')))
  end
  if plan[reads + 1] then
    return mock.tool_call('read_file', {path = plan[reads + 1][1]})
  end
  if worker then return mock.text('Worker own project-a notice alpha-probe') end
  if last.role == 'tool' and last.name == 'read_file' then
    return mock.tool_call('skill', {name = 'beta-probe', path = 'project-b'})
  end
  if last.role == 'tool' and last.name == 'skill' and last.content ~= 'Disposable skill fixture\n' then
    return mock.error('The skill was not given: ' .. nefor.json.encode(last.content))
  end
  if not applied and not worker_finished then return mock.tool_call('mag-apply', {file = 'skills-worker.mag', content = worker_source}) end
  local result = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
  -- On a busy machine the worker is still running when mag-apply answers; its result comes as a message then.
  if applied and contains(result, '"status":"executing"') then return mock.text('Waiting for the worker') end
  if not contains(result, 'Worker own project-a notice alpha-probe') then
    return mock.error('Worker did not verify its independent notice: ' .. result)
  end
  -- A success answer is reachable only after every real request and read-back above.
  return mock.text(table.concat({
    'Initial skills startup-probe and global-probe', 'Launch project notice absent',
    'Lead first project-a notice alpha-probe', 'Lead repeat project-a notice still present exactly once',
    'Lead first project-b notice beta-probe', 'Worker own project-a notice alpha-probe',
    'Old instruction notices absent',
  }, '\n\n'))
end
return {respond = respond, pace_ms = 0}
