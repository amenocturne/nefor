local mock = require('libs.mock-provider')
local program = [[
import nefor.{ShellScriptParams, Timeout, compile_graph, node_named, rename, script, *>}
import nefor.graph.{}
let first_step = script("runtime-warmup", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(3)})
let second = script("runtime-warmup-check", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(3)})
let pair = first_step *> second
// Declare the two actual shell actors as one authored leaf, with no logical children.
let warmup = assoc(pair, "nodes", [nefor.graph.logical_node(["setup"], nefor.graph.actor_ids(get(pair, "actors")))])
let prepare = rename("prepare-label", warmup)
let produce = rename("publish-label", script("runtime-output", ShellScriptParams {
  script: "printf 'terminal-witness-body'",
  cwd: ".",
  timeout: Timeout.Seconds(3),
}))
compile_graph(node_named("workflow-label", prepare *> produce))
]]

local unfinished = [[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("hold", ShellScriptParams {
  script: "sleep 90; printf 'unfinished-witness-body'",
  cwd: ".",
  timeout: Timeout.Seconds(100),
}))
]]

local function save(name, value)
  local f = assert(io.open(name .. '.json', 'w'))
  assert(f:write(nefor.json.encode(value)))
  assert(f:close())
end

local function respond(request)
  local prompt, results, earlier_answer = nil, {}, false
  for _, message in ipairs(request.messages) do
    if message.role == 'user' then prompt, results = message.content, {} end
    if message.role == 'assistant' and message.content == 'terminal witness queried' then earlier_answer = true end
    if message.role == 'tool' then results[#results + 1] = message end
  end
  assert(type(prompt) == 'string')
  if prompt == 'Start unfinished witness' then
    if #results > 0 then
      assert(#results == 1 and results[1].name == 'mag-apply')
      assert(nefor.json.decode(results[1].content).run_id)
      return mock.text('unfinished witness submitted')
    end
    return mock.tool_calls {{
      id = 'unfinished-apply', name = 'mag-apply',
      arguments = {file = 'unfinished-witness.mag', content = unfinished},
    }}
  end
  local run_id, sibling = prompt:match('^Inspect terminal witness (mag%-run%-%S+) (mag%-run%-%S+)$')
  if run_id then
    assert(earlier_answer, 'conversation did not restore before new tool call')
  else
    assert(prompt == 'Run terminal witness')
    if #results == 0 then return mock.tool_call('mag-apply', {file = 'terminal-witness.mag', content = program}) end
    assert(results[1].name == 'mag-apply')
    local applied = nefor.json.decode(results[1].content)
    if applied.status == 'executing' then
      -- A run that outlasts the tool's synchronous window acknowledges instead of
      -- answering; wait for its result so a slow machine takes the same path as
      -- a fast one. The awaited result replaces the acknowledgment.
      if #results == 1 then return mock.tool_call('mag-await', {run_id = applied.run_id}) end
      assert(results[2].name == 'mag-await')
      applied = nefor.json.decode(results[2].content)
      table.remove(results, 1)
    end
    save('apply', applied)
    run_id = assert(applied.run_id)
    table.remove(results, 1)
  end
  local prefix = prompt == 'Run terminal witness' and 'live' or 'reopened'
  if #results == 0 then
    return mock.tool_calls {{id = prefix .. '-handle', name = 'mag-status', arguments = {run_id = run_id}}}
  end
  assert(results[1].name == 'mag-status')
  save('handle', nefor.json.decode(results[1].content))
  if #results == 1 then
    return mock.tool_calls {{id = prefix .. '-listing', name = 'mag-status', arguments = {}}}
  end
  assert(results[2].name == 'mag-status')
  save('listing', nefor.json.decode(results[2].content))
  if prefix == 'reopened' then
    if #results == 2 then return mock.tool_call('mag-await', {run_id = run_id}) end
    assert(results[3].name == 'mag-await')
    save('await', results[3].content)
    if #results == 3 then return mock.tool_call('mag-terminate', {run_id = run_id}) end
    assert(results[4].name == 'mag-terminate')
    save('terminate', nefor.json.decode(results[4].content))
    if #results == 4 then
      return mock.tool_calls {{id = 'reopened-sibling', name = 'mag-status', arguments = {run_id = sibling}}}
    end
    assert(results[5].name == 'mag-status')
    save('unfinished-status', nefor.json.decode(results[5].content))
    if #results == 5 then return mock.tool_call('mag-await', {run_id = sibling}) end
    assert(results[6].name == 'mag-await')
    save('unfinished-await', results[6].content)
    if #results == 6 then return mock.tool_call('mag-terminate', {run_id = sibling}) end
    assert(#results == 7 and results[7].name == 'mag-terminate')
    save('unfinished-terminate', nefor.json.decode(results[7].content))
  end
  return mock.text('terminal witness queried')
end

mock.serve {respond = respond}
