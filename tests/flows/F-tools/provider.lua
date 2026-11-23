local mock = require('libs.mock-provider')
local function respond(request)
  local last = request.messages[#request.messages]
  if last.role == 'user' and last.content == 'Check unavailable writing tool' then
    return mock.tool_call('write_file', {path = 'must-not-exist.txt', new_string = 'unavailable write executed'})
  end
  if last.role == 'tool' then
    local content = type(last.content) == 'string' and last.content or nefor.json.encode(last.content)
    if last.name == 'write_file' and content:find('unknown tool', 1, true) then
      return mock.tool_call('read_file', {path = 'must-not-exist.txt'})
    end
    if last.name == 'read_file' then
      for i = #request.messages - 1, 1, -1 do
        local message = request.messages[i]
        if message.role == 'tool' and message.name == 'write_file' then
          local diagnostic = type(message.content) == 'string' and message.content or nefor.json.encode(message.content)
          return mock.text(diagnostic .. '\n\nRead-back: ' .. content)
        end
      end
    end
  end
  return mock.error('Unexpected request in unavailable-tool fixture')
end
mock.serve {respond = respond, pace_ms = 0}
