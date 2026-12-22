-- One agent, whose answer stops after its first piece until the driver widens the
-- terminal. The driver does that once it has seen that piece on the screen.
local mock = require('libs.mock-provider')
local first, rest = 'The violet half is written. ', 'The amber half came later.'

local source = [=[
import agents.{}
import nefor.{>>>, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, source}
let writer = agents.agent<String, TextAnswer>("writer", agents.AgentConfig {
  system: "FLOW_WRITER",
  workflow_start: agents.no_workflow_start,
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: []},
})
compile_graph(source("task", "Write both halves.") >>> writer)
]=]

local function until_resized()
  for _ = 1, 2400 do
    local size = assert(io.popen('stty size < "$NEFOR_FLOW_TTY"', 'r'))
    local line = size:read('*l') or ''
    if size:close() and tonumber(line:match('%d+%s+(%d+)')) == 171 then return end
    nefor.sleep(25)
  end
  error('The driver never resized the terminal')
end

mock.serve { chunk_codepoints = #first, respond = function(request)
  local last = request.messages[#request.messages]
  if request.system and request.system:find('FLOW_WRITER', 1, true) then
    return mock.text(first .. rest, { hold = until_resized })
  elseif last.role == 'user' and last.content == 'start the writer' then
    return mock.tool_call('mag-apply', { file = 'writer.mag', content = source })
  elseif last.role == 'user' and last.content:find('^%[mag_run%(run_name=writer') then
    return mock.text('The writer finished')
  end
  return mock.text('The writer started')
end }
