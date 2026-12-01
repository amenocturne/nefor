-- Additional mock exchanges. All markers live in the disposable workspace.
local mock = require('libs.mock-provider')
local workspace = assert(os.getenv('NEFOR_FLOW_WORKSPACE')) .. '/directory-probe/'
local M = {}

local function apply(name, source)
  return mock.tool_call('mag-apply', {file = name .. '.mag', content = source})
end

local function exists(name)
  local file = io.open(workspace .. name, 'r')
  if not file then return false end
  file:close()
  return true
end

local function deferred(message)
  if message.role ~= 'user' or type(message.content) ~= 'string' then return end
  local name = message.content:match('^%[mag_run%(run_name=([^,]+),')
  if not name then return end
  local output = message.content:match('\n%-%-%- output %-%-%-\n(.*)')
  return name, output and (output:match('^(.-)\n\n%-%-%- workflow %-%-%-') or output)
end

local child = [=[
import nefor.{*>, ShellScriptParams, Timeout, compile_graph, script}
let gate = script("child-gate", ShellScriptParams {
  script: "touch child-ready || exit 1; until test -f child-release; do sleep 0.05; done",
  cwd: ".", timeout: Timeout.Seconds(60),
})
// A second node must fire after release. An orphaned shell alone cannot pass.
let finish = script("child-finish", ShellScriptParams {
  script: "test -f child-release && touch child-finished",
  cwd: ".", timeout: Timeout.Seconds(5),
})
compile_graph(gate *> finish)
]=]

local await_marker = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("await-marker", ShellScriptParams {
  script: "touch parent-awaiting-child",
  cwd: ".", timeout: Timeout.Seconds(5),
}))
]=]

local parent = [=[
import agents.{}
import nefor.{>>>, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, source}
let worker = agents.agent<String, TextAnswer>("parent-worker", agents.AgentConfig {
  system: "FLOW_PARENT_WORKER",
  workflow_start: agents.start_workflows,
  toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["mag-apply", "mag-await"]},
})
compile_graph(source("task", "Start the gated child and await it.") >>> worker)
]=]

local probe = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("child-probe", ShellScriptParams {
  script: "until %s; do sleep 0.05; done; printf '%s'",
  cwd: ".", timeout: %s,
}))
]=]

local retry = [=[
import agents.{}
import nefor.{>>>, ToolApprovalPolicy, Toolset, compile_graph, source}
type CheckedOutput {count: Int}
let worker = agents.agent<String, CheckedOutput>("retry-worker", agents.AgentConfig {
  system: "FLOW_RETRY_WORKER",
  workflow_start: agents.no_workflow_start,
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: []},
})
compile_graph(source("task", "Return a typed count.") >>> worker)
]=]

local function retry_result(result)
  local value = result and result.value
  local output = type(value) == 'table' and value.constructor == 'Ok' and value.value
  if type(output) ~= 'table' or type(output.count) ~= 'number' then
    return mock.error('Expected corrected worker output: ' .. nefor.json.encode(value))
  end
  return mock.text('Corrected worker count: ' .. output.count)
end

local function child_result(result, prefix)
  local value = result and result.value
  local termination = type(value) == 'table' and value.termination
  if not termination or termination.constructor ~= 'ProcessExited' or termination.value.code ~= 0 then
    return mock.error('Child marker probe did not succeed: ' .. prefix)
  end
  return mock.text(prefix .. value.stdout)
end

-- The driver waits for both markers. Do not race its wait with a
-- separate short timeout in the probe that produces the answer.
local probes = {
  ['check parent awaiting child'] = {timeout = 'Timeout.Unlimited', run = 'lifecycle-ready',
    condition = 'test -f child-ready && test -f parent-awaiting-child',
    text = 'child ready and parent awaiting', prefix = 'Before termination: '},
  ['check surviving child'] = {timeout = 'Timeout.Seconds(8)', run = 'lifecycle-probe', condition = 'test -f child-finished', text = 'child finished', prefix = 'After termination: '},
}

local function probe_for_run(run)
  for _, spec in pairs(probes) do
    if spec.run == run then return spec end
  end
end

local parent_id
local inline_duplicate = false
local saw_detached = false

function M.respond(request, decoded)
  local last = request.messages[#request.messages]
  local system = request.system or ''
  local receipt = last.role == 'tool' and decoded(last.content)

  if system:find('FLOW_PARENT_WORKER', 1, true) then
    if last.role == 'user' then return apply('lifecycle-child', child) end
    if last.name == 'mag-apply' and receipt and receipt.status == 'executing' then
      -- The gate prepares the batch in order at the same tool source. The
      -- synchronous await assessment returns before the marker apply's compile
      -- and assessment, so await registers before that apply can run.
      return mock.tool_calls({
        {name = 'mag-await', arguments = {run_id = receipt.run_id}},
        {name = 'mag-apply', arguments = {file = 'lifecycle-await-marker.mag', content = await_marker}},
      })
    end
    return mock.error('Parent worker did not remain pending on its child: ' .. nefor.json.encode(last))
  end

  if system:find('FLOW_RETRY_WORKER', 1, true) then
    if last.role == 'user' then
      return mock.tool_call('write_output', {new_string = '{"count":"not an integer"}', validate = true})
    end
    if last.name == 'write_output' and receipt and receipt.validation then
      if receipt.validation.status == 'invalid' then
        return mock.tool_call('write_output', {old_string = '"not an integer"', new_string = '17', validate = true})
      end
      if receipt.validation.status == 'valid' then return mock.tool_call('submit_output', {}) end
    end
    return mock.error('Expected validation to permit a typed correction: ' .. nefor.json.encode(last))
  end

  -- Observe ordinary provider inputs, including a completion steered into a
  -- busy turn. The existing delayed run is a positive control for delivery.
  for _, message in ipairs(request.messages) do
    local name = deferred(message)
    if name == 'pwd' or name == 'list' then inline_duplicate = true end
    if name == 'delayed' then saw_detached = true end
  end
  local run, output = deferred(last)
  if run == 'pwd' or run == 'list' then return mock.text('Unexpected duplicate workflow notification') end
  if run == 'lifecycle-retry' then return retry_result(output and decoded(output)) end
  local detached_probe = probe_for_run(run)
  if detached_probe then return child_result(output and decoded(output), detached_probe.prefix) end

  if last.role == 'user' then
    if last.content == 'check inline delivery' then
      if saw_detached and not inline_duplicate then
        return mock.text('No duplicate inline notification')
      end
      return mock.error('Inline delivery check failed: detached=' .. tostring(saw_detached)
        .. ', duplicate=' .. tostring(inline_duplicate))
    elseif last.content == 'start parent workflow' then
      return apply('lifecycle-parent', parent)
    elseif last.content == 'terminate parent workflow' then
      if not parent_id or not exists('child-ready') or not exists('parent-awaiting-child')
          or exists('child-release') or exists('child-finished') then
        return mock.error('Expected a parent awaiting a started, unreleased child')
      end
      return mock.tool_call('mag-terminate', {run_id = parent_id})
    elseif probes[last.content] then
      local spec = probes[last.content]
      return apply(spec.run, probe:format(spec.condition, spec.text, spec.timeout))
    elseif last.content == 'retry typed workflow' then
      return apply('lifecycle-retry', retry)
    end
  elseif last.role == 'tool' then
    if last.name == 'mag-terminate' then
      if not receipt or not receipt.canceled or receipt.run_id ~= parent_id then
        return mock.error('Expected confirmed parent termination: ' .. nefor.json.encode(last))
      end
      local release = assert(io.open(workspace .. 'child-release', 'w'))
      assert(release:close())
      return mock.text('Parent termination confirmed')
    end
    if last.name == 'mag-apply' then
      for i = #request.messages - 1, 1, -1 do
        local message = request.messages[i]
        if message.role == 'user' and not deferred(message) then
          if message.content == 'start parent workflow' and receipt and receipt.status == 'executing' then
            parent_id = receipt.run_id
            return mock.text('Parent is running')
          elseif probes[message.content] or message.content == 'retry typed workflow' then
            if receipt and receipt.status == 'completed' then
              local spec = probes[message.content]
              if spec then return child_result(receipt.result, spec.prefix) end
              return retry_result(receipt.result)
            end
            if receipt and receipt.status == 'executing' then return mock.text('Waiting for workflow result') end
          end
          break
        end
      end
    end
  end
end

return M
