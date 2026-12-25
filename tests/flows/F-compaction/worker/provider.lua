-- One agent of a workflow, whose conversation is full after its first answer. The checkpoint
-- comes once the driver has widened the terminal, and the agent goes on when it has been
-- widened again.
local mock = require('libs.mock-provider')

local source = [=[
import agents.{}
import nefor.{>>>, TextAnswer, compile_graph, read_only_tools, source}
let writer = agents.agent<String, TextAnswer>("writer", agents.AgentConfig {
  system: "FLOW_WRITER",
  toolset: read_only_tools,
})
compile_graph(source("task", "Write about the copper bicycle.") >>> writer)
]=]

local function until_width(wanted)
  local width
  for _ = 1, 2400 do
    nefor.spawn { command = { '/bin/sh', '-c', 'stty size < "$NEFOR_FLOW_TTY"' },
      on_stdout = function(line) width = tonumber(line:match('%d+%s+(%d+)')) end, on_exit = function() end }
    mock.sleep(25)
    if width == wanted then return end
  end
  error('The driver never resized the terminal')
end

local function writer(request)
  if not request.shortened then return mock.tool_call('read_file', { path = 'notes.txt' }, { tokens = 95 }) end
  until_width(172)
  return mock.text('I still know about ' .. request.shortened.checkpoint.artifact)
end

return { context_windows = { ['mock-model'] = 100 }, compact = function()
  until_width(171)
  return mock.checkpoint('the copper bicycle')
end, respond = function(request)
  local last = request.messages[#request.messages]
  if request.system:find('FLOW_WRITER', 1, true) then return writer(request) end
  if last.role == 'user' and last.content == 'start the writer' then
    return mock.tool_call('mag-apply', { file = 'writer.mag', content = source })
  elseif last.role == 'user' and last.content:find('I still know about the copper bicycle', 1, true) then
    return mock.text('The writer finished')
  elseif last.role == 'user' then
    return mock.error(last.content)
  end
  return mock.text('The writer started')
end }
