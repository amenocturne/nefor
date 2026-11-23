local mock = require('libs.mock-provider')
mock.serve {pace_ms = 0, respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == 'user' then
    if last.content == 'Check lead recovery' then return mock.text('Lead recovery answered') end
    if last.content == 'Hold this lead turn' then
      return mock.text('The delayed turn finished normally', {delay_ms = 15000})
    end
    if last.content == 'Another prompt while busy' then
      return mock.text('The queued prompt was answered')
    end
  end
  return mock.error('Unexpected request in busy fixture')
end}
