local mock = require('libs.mock-provider')
local prefix = 'Interrupted answer prefix'
mock.serve {chunk_codepoints = #prefix, pace_ms = 60000, respond = function(request)
  local messages = request.messages
  local n = #messages
  local last = messages[n]
  if last.role == 'user' and last.content == 'Start sidebar probe' then
    return mock.text(prefix .. 'UNRELEASED TAIL')
  end
  if last.role == 'user' and last.content == 'Retry sidebar probe'
      and messages[n-1].role == 'assistant' and messages[n-1].content == prefix
      and messages[n-2].role == 'user' and messages[n-2].content == 'Start sidebar probe' then
    return mock.text('Retry retained prefix')
  end
  return mock.error('Unexpected sidebar probe request or history')
end}
