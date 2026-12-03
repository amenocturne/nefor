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
    -- A detached terminal notice may occupy its own message between the
    -- interrupted input and marker. Require the exact ordered pair, not
    -- incidental adjacency to each other or the next human submission.
    local saw_input, saw_marker = false, false
    for i = 1, #messages - 1 do
      local m = messages[i]
      if m.role == 'user' and m.content == interrupted then saw_input = true end
      if saw_input and m.role == 'assistant' and m.content == '[interrupted by user]' then saw_marker = true end
    end
    if last.role == 'user' and last.content == fresh and saw_marker then
      return mock.text('Cold lead answered only after human input')
    end
    local diagnostic = assert(io.open('cold-provider-unexpected.json', 'w'))
    assert(diagnostic:write(nefor.json.encode(messages))); assert(diagnostic:close())
    return mock.error('Unexpected cold provider request or interrupted history')
  end
  if last.role == 'user' and last.content == interrupted then
    return mock.error('Old request should never finish', {delay_ms = 60000})
  end
  return gestures.respond(messages) or mock.error('Unexpected old provider request')
end}
