local mock = require('libs.mock-provider')
local model = assert(os.getenv('NEFOR_DEFAULT_MODEL'))
local reopening = os.getenv('NEFOR_FLOW_REOPEN') == '1'

-- The reopened provider starts only after the person has chosen a model, and says itself
-- what it says then.
if reopening then
  local emit = require('core.envelope').emit_as
  local set = require('nefor.session_protocol').model_selected.kind
  local function await_file(path)
    for _ = 1, 2000 do
      local file = io.open(path, 'r')
      if file then return file end
      mock.sleep(10)
    end
    error('missing TUI receipt: ' .. path)
  end
  nefor.process.after(0, function()
    emit('mock-plugin', nil, { kind = 'chat.auth.status', provider = 'mock-plugin', state = 'connected' })
  end)
  nefor.bus.on_event(set, coroutine.wrap(function(entry)
    local body = nefor.json.decode(entry.payload).body
    assert(body.provider == 'mock-plugin')
    local out = assert(io.open('native-selection', 'a'))
    assert(out:write(body.model, '\n'))
    assert(out:close())
    assert(await_file('selection-received'):close())
    local file = await_file('restore-received')
    local session_id = assert(file:read('*l'))
    assert(file:close())
    emit('mock-plugin', nil, { kind = 'chat.model.set_ack', selection_origin = 'session_history',
      session_id = session_id, provider = 'lookalike-provider', model = 'provider-history-lookalike', reasoning_effort = 'high' })
    emit('mock-plugin', nil, { kind = 'mock-plugin.hello' })
    emit('mock-plugin', nil, { kind = 'chat.model.set_ack', selection_origin = 'provider_boot',
      provider = 'mock-plugin', model = model })
  end))
end

return { model = model, starts_in_ms = not reopening and 0, respond = function()
  local count = assert(io.open('provider-requests', 'a'))
  count:write('generate\n')
  count:close()
  return mock.text('Private file-only answer')
end }
