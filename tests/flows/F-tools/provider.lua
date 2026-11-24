local mock = require('libs.mock-provider')

local order_prompt = 'Check tool result order'

local function order_response(messages, prompt_index)
  if prompt_index == #messages then
    return mock.tool_calls {
      {id = 'call_order_z', name = 'read_file', arguments = {path = 'order-violet.txt'}},
      {id = 'call_order_a', name = 'read_file', arguments = {path = 'order-missing.txt'}},
      {id = 'call_order_m', name = 'read_file', arguments = {path = 'order-amber.txt'}},
    }
  end

  -- Reflect the provider's transcript without sorting, deduplicating, or
  -- discarding tool results with unexpected IDs.
  local results = {}
  for i = prompt_index + 1, #messages do
    local message = messages[i]
    if message.role == 'tool' then
      local content = type(message.content) == 'string' and message.content or nefor.json.encode(message.content)
      results[#results + 1] = {id = message.tool_call_id, content = content}
    end
  end
  return mock.text(nefor.json.encode(results))
end

local function respond(request)
  local last = request.messages[#request.messages]
  for i = #request.messages, 1, -1 do
    local message = request.messages[i]
    if message.role == 'user' then
      if message.content == order_prompt then
        return order_response(request.messages, i)
      end
      break
    end
  end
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
