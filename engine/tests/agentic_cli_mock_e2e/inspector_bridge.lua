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
  elseif phase == "actor-start" then
    local mock
    for _, step in ipairs(value) do
      for _, spec in ipairs(step.actors or {}) do
        if spec.name == "mock-plugin" then mock = spec.command end
      end
    end
    local lua_root
    for i, arg in ipairs(mock) do if arg == "--lua-root" then lua_root = mock[i + 1] end end
    local peer = require("libs.compositors.chat_bridge").spawn_spec({
      mock[1], "--script", NEFOR_CONFIG_DIR .. "/private_inspector_peer.lua", "--lua-root", assert(lua_root),
    }, assert(_G.FIXTURE_INSPECTOR))
    peer.terminal = nil
    value[#value + 1] = { actors = { peer } }
    local protocol = require("nefor.conversation_protocol")
    local sequence = 0
    nefor.bus.on_event(protocol.inspector_request_pending.kind, function(row, attached)
      if attached or row.historical then return end
      sequence = sequence + 1
      require("core.envelope").emit_as("fixture-inspector-fence", nil, {
        kind = "fixture.inspector_fence", occurrence = sequence,
      })
    end)
  elseif phase == "cli-frontend" then
    local start = value
    return function(options)
      table.insert(options.readiness.required_plugins, 1, "nefor-tui")
      return start(options)
    end
  end
  return value
end
