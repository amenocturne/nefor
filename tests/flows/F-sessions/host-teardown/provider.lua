local mock = require('libs.mock-provider')
local first_host, second_host, ended
nefor.on('mag.run_started', function(body)
  if body.principal ~= 'lead' then return end
  if not first_host then first_host = body.run_id
  elseif first_host ~= body.run_id then second_host = body.run_id end
end)
nefor.on('mag.run_result', function(body)
  if first_host and body.run_id == first_host then ended = body.status end
end)
mock.serve {respond = function(request)
  local messages = request.messages
  local prompt = messages[#messages].content
  if prompt == 'Open first host' then return mock.text('First opening answered') end
  if prompt == 'Check second opening' and second_host and ended == 'killed' then
    for _, m in ipairs(messages) do
      if m.content == 'Open first host' then return mock.error('previous opening leaked') end
    end
    return mock.text('Old host ended before fresh conversation')
  end
  return mock.error('Expected new host after old host termination: ' .. tostring(ended))
end}
