local mock = require('libs.mock-provider')
local function root(name) return assert(os.getenv(name)) end
local armed = false
mock.serve { model = 'mock-model', respond = function(request)
  local last = request.messages[#request.messages]
  if nefor.json.encode(request.messages):find('containment session seed', 1, true) then return mock.text('seeded') end
  if not armed then
    armed = true
    local function write(id, cwd, text)
      return {id = id, name = 'write_file', arguments = {path = 'marker.txt', cwd = cwd, new_string = text}}
    end
    return mock.tool_calls {
      write('root-b', root('NEFOR_CALLER_B'), 'worktree B'),
      write('root-a', root('NEFOR_CALLER_A'), 'worktree A'),
      write('refused-root', root('NEFOR_CALLER_OUTSIDE'), 'must not write'),
      write('relative-root', 'not-an-absolute-root', 'must not write'),
    }
  end
  if last.role == 'tool' then
    local f = assert(io.open('caller-root-feedback.json', 'w'))
    assert(f:write(nefor.json.encode(request.messages))); assert(f:close())
    return mock.text('caller-root feedback received')
  end
  return mock.error('unexpected caller-root fixture request')
end }
