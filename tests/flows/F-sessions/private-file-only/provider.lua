local mock = require('libs.mock-provider')
local model = assert(os.getenv('NEFOR_DEFAULT_MODEL'))
local reopening = os.getenv('NEFOR_FLOW_REOPEN') == '1'
mock.serve { model = model, hello = not reopening and {} or false, respond = function()
  local count = assert(io.open('provider-requests', 'a'))
  count:write('generate\n')
  count:close()
  return mock.text('Private file-only answer')
end }

if reopening then
  local function await_file(path)
    for _ = 1, 2000 do
      local file = io.open(path, 'r')
      if file then return file end
      nefor.sleep(10)
    end
    error('missing TUI receipt: ' .. path)
  end
  nefor.on_ready_ok(function()
    nefor.emit('auth.status', { state = 'connected' })
    local file = await_file('restore-received')
    local session_id = assert(file:read('*l'))
    assert(file:close())
    nefor.emit_raw('chat.model.set_ack', { selection_origin = 'session_history',
      session_id = session_id, provider = 'mock-plugin', model = 'provider-history-lookalike' })
    nefor.emit_raw('chat.toast', { id = 'history-lookalike', level = 'info',
      text = 'Provider history lookalike delivered', ttl_ms = 10000 })
  end)
  -- The stock mock handler runs first and publishes its native acknowledgement.
  nefor.on_any(function(body)
    if body.kind ~= 'mock-plugin.model.set' then return end
    local out = assert(io.open('native-selection', 'a'))
    assert(out:write(body.model, '\n'))
    assert(out:close())
    assert(await_file('selection-received'):close())
    nefor.emit('hello', { model = model })
  end)
end
