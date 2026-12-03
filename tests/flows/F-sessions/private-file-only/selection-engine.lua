-- Observe the real restore publication and redeliver that exact body on the
-- engine bus. The normal dispatch and private frontend routes remain intact.
return function(dispatch)
  local emit = require('core.envelope').emit
  local cursor, restored, redelivered = 0, nil, false
  return function(log)
    local tail = #log
    dispatch(log)
    for i = cursor + 1, tail do
      local entry = log[i]
      if not entry.historical then
        local ok, env = pcall(nefor.json.decode, entry.payload)
        local body = ok and type(env) == 'table' and env.body
        if type(body) == 'table' and body.kind == 'chat.model.set_ack' then
          if entry.origin == 'step' and env.from == 'engine' and body.selection_origin == 'session_history' then
            if restored == nil then
              restored = body
            elseif redelivered then
              emit(nil, { kind = 'chat.toast', id = 'selection-deliveries', level = 'info',
                text = 'Selection deliveries complete', ttl_ms = 10000 })
            end
          elseif env.from == 'mock-plugin' and body.selection_origin == 'provider_boot'
              and body.model == 'boot-default-model' and restored and not redelivered then
            redelivered = true
            emit(nil, restored)
          end
        end
      end
    end
    cursor = tail
  end
end
