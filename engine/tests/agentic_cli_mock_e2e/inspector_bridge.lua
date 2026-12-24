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
    local protocol = require("nefor.conversation_protocol")
    local session_start = require("nefor.session_protocol").session_start.kind
    local event = require("core.event")
    local replay = require("libs.sessions.replay")
    local inspector = assert(_G.FIXTURE_INSPECTOR)
    -- The peer's own actor: requests go to the transport, replies come back
    -- from it, session controls tell it which opening is live. The peer's script
    -- sees only what a program at the end of a pipe would, and says when it was closed.
    local handlers, ready, closed = {}, nil, function() end
    local function said(kind, body)
      body.kind = kind
      if not inspector.publish_request { from = "nefor-tui", body = body } then
        require("core.envelope").emit_as("nefor-tui", nil, body)
      end
    end
    assert(loadfile(NEFOR_CONFIG_DIR .. "/private_inspector_peer.lua", "t", setmetatable({ nefor = {
      emit_raw = said,
      on = function(kind, handle) handlers[kind] = handle end,
      on_ready = function(start) ready = start end,
      on_shutdown = function(finish) closed = finish end,
    } }, { __index = _G })))()
    local function hear(message)
      if handlers[message.body.kind] then handlers[message.body.kind](message.body, message) end
    end
    local peer
    peer = {
      name = "nefor-tui",
      connect = function()
        nefor.engine.defer(ready)
        local function close()
          closed()
          nefor.engine.defer(function() peer.on_exit(0) end)
          return true
        end
        return { close = close, kill = close }
      end,
      receive_msg = function(entry)
        if entry.origin ~= "step"
            or (entry.target ~= nil and entry.target ~= "nefor-tui") then return end
        local ev = event.decode(entry)
        if not ev or ev.decoded.type ~= "event" or ev.decoded.from == "nefor-tui" then return end
        if ev.kind == protocol.inspector_reply_pending.kind then
          local reply = inspector.take_reply { from = ev.decoded.from, body = ev.body,
            original_broadcast_step = replay.original_broadcast_step(entry) }
          if reply then hear(nefor.json.decode(reply)) end
        elseif ev.kind ~= protocol.inspector_request_pending.kind then
          local control = replay.bus_control(entry, ev.decoded)
          if control == session_start then inspector.open() end
          hear { from = ev.decoded.from, body = ev.body }
        end
      end,
    }
    value[#value + 1] = peer
    local sequence = 0
    nefor.bus.on_event(protocol.inspector_request_pending.kind, function()
      sequence = sequence + 1
      require("core.envelope").emit_as("fixture-inspector-fence", nil, {
        kind = "fixture.inspector_fence", occurrence = sequence,
      })
    end)
  end
  return value
end
