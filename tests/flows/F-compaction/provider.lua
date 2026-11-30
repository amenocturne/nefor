local mock = require('libs.mock-provider')
mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  local subject = last.role == 'user' and type(last.content) == 'string' and last.content:match('^Remember the (.+)$')
  if subject then return mock.text('Noted: ' .. subject) end
  if last.role == 'user' and last.content == 'What did I ask you to remember?' then
    for _, message in ipairs(request.messages) do
      if message.role == 'user' and message.content == 'Remember the copper bicycle' then
        return mock.text('You asked me to remember the copper bicycle.')
      end
    end
    return mock.error('The original request is missing after failed compaction')
  end
  return mock.error('Unexpected request in compaction fixture')
end}
