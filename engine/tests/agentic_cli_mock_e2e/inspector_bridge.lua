-- Run the private inspector transport in a CLI launch: the conversation
-- reader gets a transport, and an NCP peer named nefor-tui reads it, the way
-- a direct frontend would. A fence row follows each pending request.
return function(phase, value)
  if phase == "composition-start" then
    local runtime = require("libs.conversation-manager.runtime")
    local build = runtime.build
    runtime.build = function(options)
      options.inspector_transport = require("libs.conversation-manager.inspector-transport").new {
        now = nefor.engine.now, encode = nefor.json.encode, try_send = nefor.engine.try_send,
        check_frame = nefor.engine.check_frame, mint = require("core.envelope").uuid_lite,
      }
      _G.FIXTURE_INSPECTOR = options.inspector_transport
      return build(options)
    end
    local cli = require("libs.cli")
    local start = cli.start
    cli.start = function(options)
      table.insert(options.readiness.required_plugins, 1, "nefor-tui")
      return start(options)
    end
  elseif phase == "actor-start" then
    local mock
    for _, step in ipairs(value) do
      for _, spec in ipairs(step.actors or {}) do
        if spec.name == "mock-plugin" then mock = spec.command end
      end
    end
    local lua_root
    for i, arg in ipairs(mock) do if arg == "--lua-root" then lua_root = mock[i + 1] end end
    local protocol = require("nefor.conversation_protocol")
    local inspector = assert(_G.FIXTURE_INSPECTOR)
    -- The peer's own wrapper: requests go to the transport, replies come back
    -- from it, session controls tell it which opening is live.
    local peer = {
      name = "nefor-tui",
      command = { mock[1], "--script", NEFOR_CONFIG_DIR .. "/private_inspector_peer.lua", "--lua-root", assert(lua_root) },
      from_plugin = function(envs)
        for _, env in ipairs(envs) do
          if type(env.body) == "table" and not inspector.publish_request(env) then
            nefor.engine.send(nefor.json.encode { type = "event", from = env.from or "nefor-tui",
              ts = nefor.engine.now(), body = env.body })
          end
        end
      end,
      to_plugin = function(envs)
        for _, env in ipairs(envs) do
          local kind = type(env.body) == "table" and env.body.kind
          if kind == protocol.inspector_reply_pending.kind then
            local reply = inspector.take_reply(env)
            if reply then nefor.engine.deliver("nefor-tui", reply) end
          elseif kind ~= protocol.inspector_request_pending.kind and env.from ~= "nefor-tui" then
            if env.session_control then inspector.lifecycle(env.session_control, env.body) end
            nefor.engine.deliver("nefor-tui", nefor.json.encode { type = env.type, from = env.from,
              ts = env.ts, body = env.body })
          end
        end
      end,
      to_plugin_readonly = true,
      receive_msg = function() end,
    }
    value[#value + 1] = { actors = { peer } }
    local sequence = 0
    nefor.bus.on_event(protocol.inspector_request_pending.kind, function(row, attached)
      if attached or row.historical then return end
      sequence = sequence + 1
      require("core.envelope").emit_as("fixture-inspector-fence", nil, {
        kind = "fixture.inspector_fence", occurrence = sequence,
      })
    end)
  end
  return value
end
