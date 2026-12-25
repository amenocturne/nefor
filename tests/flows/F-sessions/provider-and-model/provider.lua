local mock = require('libs.mock-provider')
local provider = ...
return {
  model = provider == 'effortless' and 'effortless-model' or os.getenv('NEFOR_DEFAULT_MODEL'),
  respond = function(request)
    local requests = assert(io.open('requests.txt', 'a'))
    assert(requests:write(provider, ' ', request.model, ' ', tostring(request.reasoning_effort), '\n')):close()
    return mock.text(('Answer %d from %s'):format(#request.messages, request.model))
  end,
}
