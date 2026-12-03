local mock = require('libs.mock-provider')
mock.serve {respond = function(request)
  local last = request.messages[#request.messages]
  local f = assert(io.open('tool-provider-order.txt', 'a'))
  local kind = last.role == 'tool' and last.name or last.content
  assert(f:write(last.role, ':', tostring(kind), '\n')); assert(f:close())
  local messages = nefor.json.encode(request.messages)
  if messages:find('OLD_NATIVE_RESULT', 1, true) then return mock.error('Old native result crossed turns') end
  if last.role == 'user' and last.content == 'Stop the first native read' then
    return mock.tool_call('read_file', {path = 'old-read.txt'})
  end
  if last.role == 'user' and last.content == 'Please make a fresh native read' then
    return mock.tool_call('read_file', {path = 'new-read.txt'})
  end
  if last.role == 'tool' and last.name == 'read_file' and messages:find('NEW_NATIVE_RESULT', 1, true) then
    return mock.text('Only the fresh native result advanced the model')
  end
  return mock.error('The cancelled read unexpectedly advanced a provider turn')
end}
