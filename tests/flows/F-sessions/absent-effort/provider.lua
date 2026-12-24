local mock = require('libs.mock-provider')
local provider = ...
local model = provider == 'effortless' and 'effortless-model' or assert(os.getenv('NEFOR_DEFAULT_MODEL'))
return { model = model, respond = function(request)
  local out = assert(io.open('requests.jsonl', 'a'))
  assert(out:write(nefor.json.encode({ provider = provider, model = request.model,
    reasoning_effort = request.reasoning_effort }), '\n'))
  assert(out:close())
  return mock.text((os.getenv('FIXTURE_REOPEN') and 'Continued answer from ' or 'Answer from ') .. request.model)
end }
