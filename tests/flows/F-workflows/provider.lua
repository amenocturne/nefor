local mock = require('libs.mock-provider')
local commands = {
  ['what is my cwd'] = {name = 'pwd', argv = {'pwd'}, prefix = 'Working directory: '},
  ['list files'] = {name = 'list', argv = {'ls', '-1'}, prefix = 'Files in cwd: '},
  ['run delayed workflow'] = {name = 'delayed', argv = {'sh', '-c', 'sleep 5; cat flow-directory-probe.txt'}, prefix = 'Detached result: '},
}
local program = [=[
import nefor.{ProcessExecParams, Timeout, compile_graph, exec}
compile_graph(exec("%s", ProcessExecParams {argv: %s, cwd: ".", timeout: Timeout.Seconds(20)}))
]=]
local function decoded(text)
  if type(text) == 'table' then return text end
  local ok, value = pcall(nefor.json.decode, text)
  if ok then return value end
end
local function answer(result, prefix)
  local value = result and result.value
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
    return mock.tool_call('mag-apply', {file = cmd.name .. '.mag', content = program:format(cmd.name, nefor.json.encode(cmd.argv))})
  end
  if last.role == 'tool' and last.name == 'mag-apply' then
    local receipt = decoded(last.content)
    for i = #request.messages - 1, 1, -1 do
      local user = request.messages[i]
      local cmd = user.role == 'user' and commands[user.content]
      if cmd and receipt then
        if receipt.status == 'completed' and cmd.name ~= 'delayed' then
          return answer(receipt.result, cmd.prefix)
        end
        if receipt.status == 'executing' and cmd.name == 'delayed' and type(receipt.run_id) == 'string' then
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
