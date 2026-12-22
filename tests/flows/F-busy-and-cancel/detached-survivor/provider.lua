local mock = require('libs.mock-provider')
local gestures = dofile(assert(os.getenv('NEFOR_FLOW_DIR')) .. '/../gestures.lua')
mock.serve {chunk_codepoints = 1000, pace_ms = 60000, respond = function(request)
  return gestures.respond(request.messages) or mock.error('Unexpected request in detached workflow fixture')
end}
