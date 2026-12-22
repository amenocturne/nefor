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
local hold = 'Hold the lead before collecting'
local collection_phase

local function apply(spec)
  local tty = assert(os.getenv('NEFOR_BUSY_TTY'))
  assert(tty:match('^/dev/[%w/]+$'), 'expected fixture PTY path')
  local function resize_gate(name, width)
    local poll = ('until test "$(stty size < %s | awk \'{print $2}\')" = %d; do sleep 0.05; done')
      :format(tty, width)
    return ('let %s = script("%s", ShellScriptParams {script: %s, cwd: ".", timeout: Timeout.Seconds(60)})\n')
      :format(name:gsub('-', '_'), name, nefor.json.encode(poll))
  end
  local gates = resize_gate('resize-gate', spec.width)
  local chain = 'resize_gate'
  if spec.name == 'rewind-target' then
    -- Each resize starts a fresh visible node clock after the driver sees
    -- the gesture outcome. The final gate is never released by this probe.
    gates = resize_gate('await-picker-open', 186) .. resize_gate('await-picker-close', 187) .. gates
    chain = 'await_picker_open *> await_picker_close *> ' .. chain
  end
  return mock.tool_call('mag-apply', {file = spec.name .. '.mag', content = ([=[
import nefor.{*>, ShellScriptParams, Timeout, compile_graph, script}
%slet finish = script("report-result", ShellScriptParams {
  script: "printf '%s-result-from-second-node'", cwd: ".", timeout: Timeout.Seconds(5),
})
compile_graph(%s *> finish)
]=]):format(gates, spec.name, chain)})
end

local function user_text(message)
  if message and message.role == 'user' and type(message.content) == 'string' then return message.content end
end

local function is_survivor_result(text)
  return text and text:find(survivor_result, 1, true) ~= nil
end

function M.respond(messages)
  local last = messages[#messages]
  local text = user_text(last)
  if collection_phase == 'expect-hold' and text == hold then
    collection_phase = 'expect-collection'
    return mock.error('Cancellation fixture was not interrupted', {delay_ms = 60000})
  end
  if collection_phase == 'expect-hold' or collection_phase == 'expect-collection' then
    -- Judge the first request, not cumulative history on a later retry. The
    -- collection prompt and the workflow output must be fresh input together.
    collection_phase = 'failed'
    local previous = user_text(messages[#messages - 1])
    if text ~= collect and previous ~= collect then
      return mock.error('Detached result reached the provider before the collection prompt')
    end
    if not ((text == collect and is_survivor_result(previous))
        or (previous == collect and is_survivor_result(text))) then
      return mock.error('Detached result missing from the first request with the collection prompt')
    end
    collection_phase = 'collected'
    return mock.text('Lead received the detached result with human input')
  end
  if collection_phase == 'failed' then
    return mock.error('The first request after lead cancellation failed the detached result check')
  end
  if last.role == 'user' then
    local workflow = workflows[last.content]
    if workflow then return apply(workflow) end
    if last.content == 'Hold a lead for gesture testing' then
      return mock.text('Cancellation fixture was not interrupted', {
        reasoning = { 'Gesture test turn started', 'Unreleased reasoning' },
      })
    end
    if last.content == 'Interrupt before answer text' then
      -- The first reasoning chunk proves the request started. Mock pacing
      -- holds the second reasoning chunk and all answer text.
      return mock.text('Delayed text for the empty-answer probe', {
        reasoning = {'Thinking before the held answer', 'The second reasoning chunk'},
      })
    end
    if last.content == 'Check empty interruption history' then
      local interrupted = messages[#messages - 1]
      if user_text(messages[#messages - 2]) == 'Interrupt before answer text'
          and interrupted.role == 'assistant' and interrupted.content == '[interrupted by user]' then
        return mock.text('Next request carried the empty interruption marker')
      end
      if user_text(interrupted) == 'Interrupt before answer text' then
        return mock.text('Next request placed the two user prompts next to each other')
      end
      return mock.text('Next request had unexpected preceding history')
    end
    if last.content == 'Stream then interrupt' then
      return mock.text(partial .. 'This tail must never arrive')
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
        local name = workflows[message.content].name
        if name == 'survivor' then collection_phase = 'expect-hold' end
        return mock.text('Detached ' .. name .. ' is pending')
      end
    end
  end
end

return M
