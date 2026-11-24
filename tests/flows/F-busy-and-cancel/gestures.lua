local mock = require('libs.mock-provider')
local M = {}
local workflows = {
  ['Detach survivor'] = {name = 'survivor', width = 185},
  ['Detach first target'] = {name = 'first-target', width = 199},
  ['Detach second target'] = {name = 'second-target', width = 199},
  ['Detach rewind target'] = {name = 'rewind-target', width = 199},
}
local prefix = 'A partial answer was streamed.'
-- Keep the first chunk short on screen; the mock pauses before the tail.
local partial = prefix .. string.rep(' ', 1000 - #prefix)
local collect = 'Collect detached result'
local survivor_result = 'survivor-result-from-second-node'
local missed = false
local premature = false

local function apply(spec)
  local tty = assert(os.getenv('NEFOR_BUSY_TTY'))
  assert(tty:match('^/dev/[%w/]+$'), 'expected fixture PTY path')
  local poll = ('until test "$(stty size < %s | awk \'{print $2}\')" = %d; do sleep 0.05; done')
    :format(tty, spec.width)
  return mock.tool_call('mag-apply', {file = spec.name .. '.mag', content = ([=[
import nefor.{*>, ShellScriptParams, Timeout, compile_graph, script}
let gate = script("resize-gate", ShellScriptParams {
  script: %s, cwd: ".", timeout: Timeout.Seconds(60),
})
let finish = script("report-result", ShellScriptParams {
  script: "printf '%s-result-from-second-node'", cwd: ".", timeout: Timeout.Seconds(5),
})
compile_graph(gate *> finish)
]=]):format(nefor.json.encode(poll), spec.name)})
end

function M.respond(messages)
  local last = messages[#messages]
  local human_present, result_present = false, false
  for _, message in ipairs(messages) do
    if message.role == 'user' and type(message.content) == 'string' then
      if message.content == collect then human_present = true end
      if message.content:find(survivor_result, 1, true) then result_present = true end
    end
  end
  if result_present and not human_present then premature = true end
  if last.role == 'user' then
    local workflow = workflows[last.content]
    if workflow then return apply(workflow) end
    if last.content == 'Stream then interrupt' then
      return mock.text(partial .. 'This tail must never arrive')
    end
    if last.content == collect or (type(last.content) == 'string' and last.content:find(survivor_result, 1, true)) then
      if premature then return mock.error('Detached result arrived before human input') end
      if not result_present then missed = true end
      if missed then return mock.error('Detached result missing from the first request after human input') end
      return mock.text('Lead received the detached result with human input')
    end
    if last.content == 'Recall interrupted answer' then
      for _, message in ipairs(messages) do
        if message.role == 'assistant' and type(message.content) == 'string'
            and message.content:gsub('%s+$', '') == prefix then
          return mock.text('Next request retained the recorded answer prefix')
        end
      end
      return mock.text('Next request did not retain the answer prefix')
    end
  elseif last.role == 'tool' and last.name == 'mag-apply' then
    local receipt = last.content
    if type(receipt) == 'string' then receipt = nefor.json.decode(receipt) end
    if type(receipt) ~= 'table' or receipt.status ~= 'executing' then return mock.error('Expected a detached workflow') end
    for i = #messages - 1, 1, -1 do
      local message = messages[i]
      if message.role == 'user' and workflows[message.content] then
        return mock.text('Detached ' .. workflows[message.content].name .. ' is pending')
      end
    end
  end
end

return M
