local mock = require('libs.mock-provider')
local round = 0
return mock.serve { model = 'mock-model', respond = function(request)
  if os.getenv('M6_REPLAY') then return mock.text('resumed') end
  if nefor.json.encode(request.messages):find('containment session seed', 1, true) then
    return mock.text('seeded')
  end
  round = round + 1
  if round == 1 then
    return mock.tool_calls {
      { name = 'write_file', arguments = { path = 'inside.txt', new_string = 'inside bytes' }, id = 'inside' },
      { name = 'write_file', arguments = { path = 'escape/target.txt', new_string = 'outside bytes' }, id = 'outside' },
      { name = 'write_file', arguments = { path = 'missing-parent/invalid.txt', new_string = 'invalid' }, id = 'invalid' },
    }
  end
  local f = assert(io.open('feedback.json', 'w'))
  assert(f:write(nefor.json.encode(request.messages))); assert(f:close())
  return mock.text('done')
end }
