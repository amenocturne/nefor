local mock = require('libs.mock-provider')
mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  local subject = last.role == 'user' and type(last.content) == 'string' and last.content:match('^Remember the (.+)$')
  if subject then return mock.text('Noted: ' .. subject) end
  return mock.error('Unexpected request in compaction fixture')
end}
