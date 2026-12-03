local mock = require('libs.mock-provider')
local model = nefor.name == 'effortless' and 'effortless-model' or assert(os.getenv('NEFOR_DEFAULT_MODEL'))
mock.serve { model = model, respond = function(request)
  local out = assert(io.open('requests.jsonl', 'a'))
  assert(out:write(nefor.json.encode({ provider = nefor.name, model = request.model,
    reasoning_effort = request.body.reasoning_effort }), '\n'))
  assert(out:close())
  return mock.text((os.getenv('FIXTURE_REOPEN') and 'Continued answer from ' or 'Answer from ') .. request.model)
end }
