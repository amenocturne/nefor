-- Observe the real restore publication and redeliver it with distinct old
-- values on the same opening, through the normal private frontend route.
return function(dispatch)
  local emit = require('core.envelope').emit
  local cursor, restored, split_reasoning, redelivered = 0, nil, nil, false
  return function(log)
    local tail = #log
    dispatch(log)
    for i = cursor + 1, tail do
      local entry = log[i]
      if not entry.historical and entry.origin == 'step' and not entry.target then
        local ok, env = pcall(nefor.json.decode, entry.payload)
        local body = ok and type(env) == 'table' and env.body
        if type(body) == 'table' then
          if env.from == 'engine' and body.kind == 'chat.model.set_ack'
              and body.selection_origin == 'session_history' and not restored then
            restored = body
          elseif env.from == 'engine' and body.kind == 'chat.reasoning.set_ack' and restored and not redelivered then
            split_reasoning = body
          elseif env.from == 'mock-plugin' and body.kind == 'chat.model.set_ack' and body.selection_origin == 'provider_boot'
              and body.model == 'boot-default-model' and restored and not redelivered then
            redelivered = true
            restored.provider, restored.reasoning_effort = 'stale-provider', 'high'
            emit(nil, restored)
            if split_reasoning then
              split_reasoning.provider, split_reasoning.effort = restored.provider, restored.reasoning_effort
              emit(nil, split_reasoning)
            end
            emit(nil, { kind = 'chat.toast', id = 'selection-deliveries', level = 'info',
              text = 'Selection deliveries complete', ttl_ms = 10000 })
          end
        end
      end
    end
    cursor = tail
  end
end
