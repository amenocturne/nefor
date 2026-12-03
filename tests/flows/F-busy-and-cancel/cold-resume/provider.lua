local mock = require('libs.mock-provider')
local root = assert(os.getenv('NEFOR_FLOW_DIR'))
local gestures = dofile(root .. '/../gestures.lua')
local reopened = os.getenv('NEFOR_COLD_FLOW_STAGE') == 'reopened'
local fresh = 'Human input after cold reopen'
local interrupted = 'Interrupt just before cold reopen'
mock.serve {respond = function(request)
  local messages = request.messages
  local last = messages[#messages]
  if reopened then
    local trace = assert(io.open('cold-provider-prompts.txt', 'a'))
    assert(trace:write(tostring(last and last.content), '\n')); assert(trace:close())
    local reply, previous = messages[#messages - 1], messages[#messages - 2]
    if last.role == 'user' and last.content == fresh and previous and previous.role == 'user'
        and previous.content == interrupted and reply and reply.role == 'assistant'
        and reply.content == '[interrupted by user]' then
      return mock.text('Cold lead answered only after human input')
    end
    return mock.error('Unexpected cold provider request or interrupted history')
  end
  if last.role == 'user' and last.content == interrupted then
    return mock.error('Old request should never finish', {delay_ms = 60000})
  end
  return gestures.respond(messages) or mock.error('Unexpected old provider request')
end}
