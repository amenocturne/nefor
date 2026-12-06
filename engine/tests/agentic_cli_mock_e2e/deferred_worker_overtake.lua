-- Installed only in the copied example composition by the overtake test.
return function(mag, gate)
  local to_mag, from_mag = mag.to_plugin, mag.from_plugin
  local action_id, action_result, worker_id, ack, released
  local prefix = "test-overtake:"

  local function trace(stage, id)
    local file = assert(io.open("overtake-trace", "a"))
    assert(file:write(stage, " ", id, "\n"))
    assert(file:close())
  end

  local function advance_child()
    if ack and action_result then
      local env = action_result
      action_result = nil
      to_mag({env})
    end
  end

  mag.to_plugin = function(envs)
    for _, env in ipairs(envs) do
      local b = env.body
      if not env.replay and b.kind == "action.result" and b.id == action_id then
        assert(not action_result and not released)
        action_result = env
        advance_child()
      elseif not env.replay and env.from == gate and b.kind == "tool.result"
          and b.completion_delivery == "async" and b.id == worker_id then
        assert(not ack and not released)
        ack = env
        trace("hold", b.id)
        advance_child()
      elseif not env.replay and b.kind == "mag.deferred_reply" and ack and b.id == ack.body.id then
        trace("relay", b.id)
        to_mag({env, {
          type = "event", from = "overtake-fixture", ts = env.ts,
          body = { kind = "mag.ping", id = prefix .. b.id },
        }})
      else
        to_mag({env})
      end
    end
  end

  mag.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      local b = env.body
      if b.kind == "action.request" and b.operation == "shell.script" then
        assert(not action_id)
        action_id = b.id
      elseif b.kind == gate .. ".tool.invoke" and b.invocation.principal == "subagent" then
        assert(not worker_id)
        worker_id = b.invocation.capability_id
      elseif b.kind == "mag.pong" and ack and b.in_reply_to == prefix .. ack.body.id then
        -- MAG handles deferred ingress and ping sequentially on stdin. The
        -- real relay has been processed before the peer answers the barrier.
        local held = ack
        ack, released = nil, true
        trace("release", held.body.id)
        to_mag({held})
      end
    end
    from_mag(envs)
  end
end
