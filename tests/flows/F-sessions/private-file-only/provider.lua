local mock = require('libs.mock-provider')
mock.serve { respond = function()
  local count = assert(io.open('provider-requests', 'a'))
  count:write('generate\n')
  count:close()
  return mock.text('Private file-only answer')
end }
