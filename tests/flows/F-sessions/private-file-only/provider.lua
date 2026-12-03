local mock = require('libs.mock-provider')
mock.serve { model = assert(os.getenv('NEFOR_DEFAULT_MODEL')), respond = function()
  local count = assert(io.open('provider-requests', 'a'))
  count:write('generate\n')
  count:close()
  return mock.text('Private file-only answer')
end }
