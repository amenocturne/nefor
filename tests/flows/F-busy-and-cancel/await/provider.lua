local mock = require('libs.mock-provider')
local graph = [=[
import nefor.{*>, ShellScriptParams, Timeout, compile_graph, script}
let gate = script("await-gate", ShellScriptParams {
  script:"touch await-child-ready; until test -f await-child-release; do sleep 0.05; done",
  cwd:".", timeout:Timeout.Seconds(60),
})
let finish = script("await-child-finish", ShellScriptParams {
  script:"touch await-child-finished", cwd:".", timeout:Timeout.Seconds(5),
})
compile_graph(gate *> finish)
]=]
local function exists(name)
  local f = io.open(name, 'r'); if not f then return false end; assert(f:close()); return true
end
mock.serve {respond = function(request)
  local last = request.messages[#request.messages]
  local trace = assert(io.open('await-provider-calls.txt', 'a'))
  local detached = last.role == 'user' and type(last.content) == 'string'
    and last.content:match('^%[mag_run%(run_name=await%-child,') ~= nil
  assert(trace:write(last.role, ':', tostring(detached and 'await-child-nudge'
    or (last.role == 'tool' and last.name or last.content)), '\n')); assert(trace:close())
  if detached then
    if not exists('await-child-finished') then return mock.error('Nudge before child finished') end
    return mock.text('Detached completion reached a separate turn')
  end
  if last.role == 'user' and last.content == 'Start and await the held child' then
    return mock.tool_call('mag-apply', {file = 'await-child.mag', content = graph})
  end
  if last.role == 'tool' and last.name == 'mag-apply' then
    local receipt = type(last.content) == 'table' and last.content or nefor.json.decode(last.content)
    if receipt.status ~= 'executing' then return mock.error('Expected an active child') end
    local deadline = os.time() + 20
    repeat
      if exists('await-child-ready') then return mock.tool_call('mag-await', {run_id = receipt.run_id}) end
      nefor.sleep(25)
    until os.time() >= deadline
    return mock.error('Child was not running when entering await')
  end
  if last.role == 'user' and last.content == 'Fresh input while child is still held' then
    if exists('await-child-release') or exists('await-child-finished') then return mock.error('Child released before new input') end
    local f = assert(io.open('await-child-release', 'w')); assert(f:close())
    return mock.text('Fresh input answered without waiting on the old child')
  end
  return mock.error('Cancelled await unexpectedly resumed the provider')
end}
