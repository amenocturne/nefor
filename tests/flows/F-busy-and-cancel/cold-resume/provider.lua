local mock = require('libs.mock-provider')
local root = assert(os.getenv('NEFOR_FLOW_DIR'))
local gestures = dofile(root .. '/../gestures.lua')
local reopened = os.getenv('NEFOR_COLD_FLOW_STAGE') == 'reopened'
local fresh = 'Human input after cold reopen'
local interrupted = 'Interrupt just before cold reopen'
local prefix = 'Accepted prefix before cold reopen'
local tail = 'Unaccepted tail must never arrive'
mock.serve {chunk_codepoints = 1000, pace_ms = 60000, respond = function(request)
  local messages = request.messages
  local last = messages[#messages]
  if reopened then
    local trace = assert(io.open('cold-provider-prompts.txt', 'a'))
    assert(trace:write(tostring(last and last.content), '\n')); assert(trace:close())
    -- Require the bytes actually accepted before stop, not an assistant
    -- marker when no assistant message has been recorded.
    local saw_input, saw_prefix = false, false
    for i = 1, #messages - 1 do
      local m = messages[i]
      if m.role == 'user' and m.content == interrupted then saw_input = true end
      if saw_input and m.role == 'assistant' and type(m.content) == 'string' then
        if m.content:find(tail, 1, true) then return mock.error('Unaccepted old tail was replayed') end
        if m.content:gsub('%s+$', '') == prefix then saw_prefix = true end
      end
    end
    if last.role == 'user' and last.content == fresh and saw_prefix then
      return mock.text('Cold lead answered only after human input')
    end
    local diagnostic = assert(io.open('cold-provider-unexpected.json', 'w'))
    assert(diagnostic:write(nefor.json.encode(messages))); assert(diagnostic:close())
    return mock.error('Unexpected cold provider request or interrupted history')
  end
  if last.role == 'user' and last.content == interrupted then
    return mock.text(prefix .. string.rep(' ', 1000 - #prefix) .. tail)
  end
  return gestures.respond(messages) or mock.error('Unexpected old provider request')
end}
