-- Run the private inspector transport in a CLI launch: the conversation
-- reader gets a transport, and a peer named nefor-tui reads it, the way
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
    for _, spec in ipairs(value) do
      if spec.name == "mock-plugin" then mock = spec.command end
    end
    local lua_root
    for i, arg in ipairs(mock) do if arg == "--lua-root" then lua_root = mock[i + 1] end end
    local protocol = require("nefor.conversation_protocol")
    local session_start = require("nefor.session_protocol").session_start.kind
    local event = require("core.event")
    local replay = require("libs.sessions.replay")
    local inspector = assert(_G.FIXTURE_INSPECTOR)
    -- The peer's own actor: requests go to the transport, replies come back
    -- from it, session controls tell it which opening is live. The peer reads
    -- `{ from, body }` lines and writes message bodies.
    local peer
    peer = require("libs.json-lines-plugin").new {
      name = "nefor-tui",
      command = { mock[1], "--script", NEFOR_CONFIG_DIR .. "/private_inspector_peer.lua", "--lua-root", assert(lua_root) },
      on_ready = function() end,
      on_line = function(body)
        if not inspector.publish_request { from = "nefor-tui", body = body } then
          require("core.envelope").emit_as("nefor-tui", nil, body)
        end
      end,
      receive_msg = function(entry)
        if entry.historical or entry.origin ~= "step"
            or (entry.target ~= nil and entry.target ~= "nefor-tui") then return end
        local ev = event.decode(entry)
        if not ev or ev.decoded.type ~= "event" or ev.decoded.from == "nefor-tui" then return end
        if ev.kind == protocol.inspector_reply_pending.kind then
          local reply = inspector.take_reply { from = ev.decoded.from, body = ev.body,
            original_broadcast_step = replay.original_broadcast_step(entry) }
          if reply then
            local ok, err = nefor.engine.deliver("nefor-tui", reply)
            assert(ok, err and err.message)
          end
        elseif ev.kind ~= protocol.inspector_request_pending.kind then
          local control = replay.bus_control(entry, ev.decoded)
          if control == session_start then inspector.open(ev.body) end
          peer.send { from = ev.decoded.from, body = ev.body }
        end
      end,
    }
    value[#value + 1] = peer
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
