local mock = require('libs.mock-provider')
local commands = {
  ['what is my cwd'] = {name = 'pwd', argv = {'pwd'}, prefix = 'Working directory: '},
  ['list files'] = {name = 'list', argv = {'ls', '-1'}, prefix = 'Files in cwd: '},
  ['run delayed workflow'] = {name = 'delayed', argv = {'sh', '-c', 'until test -f delayed-release; do sleep 0.05; done; cat flow-directory-probe.txt'}, prefix = 'Detached result: '},
}
local program = [=[
import nefor.{ProcessExecParams, Timeout, compile_graph, exec}
compile_graph(exec("%s", ProcessExecParams {argv: %s, cwd: ".", timeout: Timeout.Seconds(20)}))
]=]
local list_program = [=[
import core.types.{Either}
import nefor.{Graph, Into, ProcessExecParams, ProcessResult, Timeout, add_edges, compile_topology, edge_into, exec, output, subgraph, whole_input, whole_output}

let listing = exec("%s", ProcessExecParams {argv: %s, cwd: ".", timeout: Timeout.Seconds(20)})
let result = output<Either<Bool, ProcessResult>>("result")
let sender = subgraph(listing, [], [whole_output("listing", listing)])
let receiver = subgraph(result, [whole_input("report", result)], [])

compile_topology((|graph| => add_edges(graph, [
  edge_into(sender, "listing", receiver, "report", Into.Right),
])): fn(Graph) -> Graph)
]=]
local function decoded(text)
  if type(text) == 'table' then return text end
  local ok, value = pcall(nefor.json.decode, text)
  if ok then return value end
end
local function answer(result, prefix, expected_constructor)
  local value = result and result.value
  if expected_constructor then
    if type(value) ~= 'table' or value.constructor ~= expected_constructor then
      return mock.error('Expected ' .. expected_constructor .. ' from the workflow: ' .. nefor.json.encode(result))
    end
    value = value.value
  end
  local term = type(value) == 'table' and value.termination
  if not term or term.constructor ~= 'ProcessExited' or term.value.code ~= 0 or type(value.stdout) ~= 'string' then
    return mock.error('Expected actual process result: ' .. nefor.json.encode(result))
  end
  return mock.text(prefix .. value.stdout:gsub('%s+$', ''))
end
local function respond(request)
  local last = request.messages[#request.messages]
  if last.role == 'user' and commands[last.content] then
    local cmd = commands[last.content]
    local source = cmd.name == 'list' and list_program or program
    return mock.tool_call('mag-apply', {file = cmd.name .. '.mag', content = source:format(cmd.name, nefor.json.encode(cmd.argv))})
  end
  if last.role == 'tool' and (last.name == 'mag-apply' or last.name == 'mag-await') then
    local receipt = decoded(last.content)
    for i = #request.messages - 1, 1, -1 do
      local user = request.messages[i]
      local cmd = user.role == 'user' and commands[user.content]
      if cmd and receipt then
        -- A run that outlasts the tool's synchronous window answers with an
        -- acknowledgment and delivers its result later; wait for it so a slow
        -- machine takes the same path as a fast one.
        if last.name == 'mag-apply' and receipt.status == 'executing' and cmd.name ~= 'delayed'
            and type(receipt.run_id) == 'string' then
          return mock.tool_call('mag-await', {run_id = receipt.run_id})
        end
        if receipt.status == 'completed' and cmd.name ~= 'delayed' then
          return answer(receipt.result, cmd.prefix, cmd.name == 'list' and 'Right' or nil)
        end
        if receipt.status == 'executing' and cmd.name == 'delayed' and type(receipt.run_id) == 'string' then
          local release = assert(io.open(assert(os.getenv('NEFOR_FLOW_WORKSPACE')) .. '/directory-probe/delayed-release', 'w'))
          assert(release:close())
          return mock.text('Still running: ' .. receipt.run_id)
        end
        break
      end
    end
  end
  if last.role == 'user' and type(last.content) == 'string' then
    local output = last.content:match('^%[mag_run%(run_name=delayed,.*\n%-%-%- output %-%-%-\n(.*)')
    if output then
      output = output:match('^(.-)\n\n%-%-%- workflow %-%-%-') or output
      return answer(decoded(output), commands['run delayed workflow'].prefix)
    end
  end
  return mock.error('Unexpected workflow exchange: ' .. nefor.json.encode(last))
end
local lifecycle = dofile(assert(os.getenv('NEFOR_FLOW_DIR')) .. '/lifecycle.lua')
mock.serve {
  respond = function(request) return lifecycle.respond(request, decoded) or respond(request) end,
  pace_ms = 0,
}
