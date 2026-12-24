-- What reaches the chat from the bus, what the chat may send there, and how its
-- session opens and ends.
--
-- An engine runs one session, and the chat follows it:
--
--   waiting ── session_start ─────────────────────────────> active   new or saved
--   waiting ── transition_failed ──> over                            it can't open
--
-- What others report before the session is active is kept, and shown then. The
-- rows of a saved session are prepared before the recorder announces it
-- (saved_session.lua) and shown all at once.
--
-- Leaving, for another session or for good, ends the engine. Before that the
-- recorder writes the rest of the session and says so (`flush`).
--
--   bus <──> this file <──> actor.lua <──> connector.lua <──> terminal
--                             │
--                             └─ the chat: terminal_chat.lua, chat/

local event = require("core.event")
local envelope = require("core.envelope")
local session = require("nefor.session_protocol")
local conversation = require("nefor.conversation_protocol")
local decode_owned = require("core.json_decode").owned
local saved_session = require("frontend.saved_session")
local routes = require("frontend.routes")
local messages = require("frontend.chat.opening_messages")
local inspector_feed = require("frontend.inspector_feed")
local actor = require("frontend.actor")
local connector = require("frontend.connector")

local M = {}

-- The name the chat has on the bus.
local SCREEN = "nefor-tui"

local function log_error(message)
  nefor.log.error("Private frontend: " .. tostring(message))
end

local function print_error(message)
  io.stderr:write("nefor: " .. message .. "\n")
  io.stderr:flush()
end

function M.new(options)
  local recorder, chat = assert(options.sessions), assert(options.chat)
  local providers, gate = assert(options.provider_peers), assert(options.tool_gate)
  local exec, inspector = options.exec, options.inspector
  local sources, projections = routes.live_routes(providers, gate)
  local in_inspector = inspector_feed.new(gate)
  -- Whether this engine was started to open a saved session.
  local resuming = options.resuming == true

  local phase = "waiting"
  local current          -- the session_start of the session
  local early = {}       -- what was reported before the session was active
  local prepared         -- a saved session's rows, ready to show
  local can_retry        -- the session was refused, and another may be opened
  local leaving          -- the terminal goes on to another engine
  local flush            -- the recorder was asked to finish, by this request
  local closed
  local waited_for = {}  -- the programs that take long to start
  local connection, stop_display -- the terminal, once it is there

  -- Set by the actor: show a message from the bus, one of our own, or many at
  -- once.
  local show, show_own, show_all

  -- === Ending the engine ===

  -- How the workflows of a saved session ended may still be on its way.
  local cancel_saved_runs
  local function stop_awaiting_runs()
    if cancel_saved_runs then cancel_saved_runs() end
    cancel_saved_runs = nil
  end

  local function close(code, reason)
    if closed then return end
    closed, phase = true, "over"
    stop_awaiting_runs()
    if inspector then inspector.disconnect() end
    if code ~= 0 and reason then
      log_error(reason)
      -- The terminal prints it once the screen is gone.
      if not exec then connection.send { kind = "close", message = reason } end
    end
    options.shutdown(code)
  end

  -- Ask the recorder to finish writing. The bus keeps the order, so its answer
  -- comes after everything the chat sent before is written. A saved session can
  -- hold such answers too, but its rows are on the bus before anything is asked.
  local function request_flush()
    stop_awaiting_runs()
    local id = recorder.current_id()
    if not id then return close(0) end
    flush = envelope.uuid_lite()
    local sent, err = envelope.checked_emit_as("example-agent", "sessions", session.flush_requested {
      request_id = flush, session_id = id, producer_id = recorder.producer_id(),
      allow_empty_handoff = true,
    })
    if not sent then
      log_error(err)
      close(1, "Cannot request session flush")
    end
  end

  local function flushed(entry)
    if not flush or closed then return end
    local done = event.decode(entry).body
    -- An actor of the config may have asked for a flush of its own.
    if done.request_id ~= flush then return end
    if done.error then return close(1, done.error.message) end
    if exec then return exec.flushed() end
    close(0)
  end

  -- The person quit, and the terminal is closed.
  local function quit()
    if leaving or flush or closed then return end
    if phase ~= "active" and resuming then return close(0) end
    request_flush()
  end

  -- The person chose another session, which another engine runs:
  --
  --   1. a saved session is checked; if it can't be opened, the chat says why
  --   2. the terminal is told which session comes next, and accepts
  --   3. the recorder writes the rest of this session, if it ever opened
  --   4. this engine stops, and the nefor program starts the next one
  local function switch(request)
    if leaving or flush or closed or not (phase == "active" or can_retry) then return end
    local problem = request.resume and recorder.check_import(request.resume, options.validate_import)
    if problem then
      local shown, err = show_own { from = "frontend", body = { kind = messages.switch_refused, message = problem } }
      if not shown then log_error(err) end
      return
    end
    leaving = true
    stop_awaiting_runs()
    if inspector then inspector.disconnect() end
    stop_display()
    connection.handoff(request, function()
      if can_retry then return close(0) end
      request_flush()
    end)
  end

  -- === Opening the session ===

  local function activate()
    phase = "active"
    if exec then exec.opened(current.session_id) end
    if inspector then inspector.open() end
    for _, entry in ipairs(early) do show(entry) end
    early = {}
    if chat.on_open and not exec then envelope.emit_as(SCREEN, nil, chat.on_open) end
  end

  -- lead-workflow reads the same rows, and may be done with them after the chat.
  -- It calls back at once if it is done already, and then returns nothing.
  local function await_saved_runs()
    if not options.when_terminal_projection_ready then return end
    cancel_saved_runs = options.when_terminal_projection_ready(function(rows)
      cancel_saved_runs = nil
      if #rows == 0 then return end
      local shown, err = show_own { from = "frontend", body = { kind = messages.saved_runs, runs = rows } }
      if not shown then log_error(err) end
    end)
  end

  -- What the recorder (libs/sessions) reports. It opens one session per engine:
  -- it says so once, or once that it can't. The same said again is a mistake of
  -- the config, and changes nothing.
  local on = {}

  on[session.session_start.kind] = function(entry, msg)
    if phase ~= "waiting" then return end
    current = msg.body
    phase = "active"
    if prepared then
      local shown, err = show_all(prepared)
      if not shown then return close(1, err) end
      prepared = nil
      await_saved_runs()
    else
      show(entry)
    end
    activate()
  end

  -- There is no such session, or it can't be written. Nothing is lost, so the
  -- person can try another.
  on[session.transition_failed.kind] = function(_entry, msg)
    if phase ~= "waiting" then return end
    local reason = msg.body.message
    if exec then
      print_error(reason)
      return close(2, reason)
    end
    phase, can_retry = "over", true
    local shown, err = show_own { from = "frontend", body = { kind = messages.session_rejected, message = reason } }
    if not shown then close(1, err) end
  end

  -- The text of a tool result the inspector asked for stays off the bus. A
  -- marker says when it is ready (libs/conversation-manager/inspector-transport).
  on[conversation.inspector_reply_pending.kind] = function(_entry, msg)
    local wire = inspector
      and inspector.take_reply { from = msg.decoded.from, body = msg.body, original_broadcast_step = true }
    if not wire then return end
    local shown, err = show_own(decode_owned(wire))
    if not shown then log_error(err) end
  end

  -- Everything else: what the agents of a workflow are doing (inspector_feed.lua),
  -- and the messages routes.lua lists.
  local function report(entry, msg)
    if phase == "active" and in_inspector(msg) then return show(entry, msg.body) end
    local is_shown = sources[msg.kind]
    if not is_shown or not is_shown(msg.decoded.from, msg.body, entry) then return end
    if phase == "active" then return show(entry) end
    early[#early + 1] = entry
  end

  local function receive(entry)
    if closed or leaving or flush then return end
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= SCREEN) then return end
    local msg = event.decode(entry)
    if not msg or msg.decoded.type ~= "event" then return end
    if exec and msg.kind == session.persistence_failed.kind then
      return close(1, msg.body.message)
    end
    if phase == "over" then return end
    local handler = on[msg.kind]
    if handler then return handler(entry, msg) end
    report(entry, msg)
  end

  -- === What the chat asks for ===

  local function publish(body)
    if phase ~= "active" or leaving or flush then return end
    if body.kind == conversation.tool_result_request.kind then
      if inspector then inspector.publish_request { from = SCREEN, body = body } end
      return
    end
    envelope.emit_as(SCREEN, nil, body)
  end

  -- A new session has nothing to show until it is open, and must not look ready. When
  -- that takes long, it says what it waits for. A saved one shows that it is loading.
  local view = chat.view ---@type function
  chat.view = function(state, failed)
    local opening = phase == "waiting" and not resuming
    if not opening or #waited_for > 0 then return view(state, failed, opening) end
  end

  -- Something could not be sent to the terminal.
  local function send_failed(message)
    stop_awaiting_runs()
    log_error(message)
    if exec then
      exec.interrupt()
      close(1, tostring(message))
    elseif (flush or can_retry) and not leaving then close(1, tostring(message)) end
  end

  -- The channel stays open until this engine exits. Without it nobody is there,
  -- so stop instead of running on unseen.
  local function terminal_lost(message)
    if exec then exec.interrupt() end
    close(1, message)
  end

  local function start()
    nefor.bus.on_event(session.flush_done.kind, flushed)
    stop_display = actor.install {
      chat = chat, exec = exec, display = projections,
      open_link = options.open_link,
      publish = publish, switch = switch, quit = quit, failed = send_failed,
      connect = function(receive_input)
        connection = connector.open(options.channel, receive_input, send_failed, terminal_lost)
        return connection
      end,
      fold = function(show_entry, show_message, show_batch)
        show, show_own, show_all = show_entry, show_message, show_batch
        nefor.bus.on_entry(receive)
      end,
    }
  end

  return {
    -- Build what a saved session will show, from its rows.
    prepare_import = function(rows, id)
      prepared = saved_session.prepare(rows, id, gate)
    end,
    start = start,
    fail = function(message) close(1, message) end,
    -- The programs that have not started yet, by name. None ends it.
    waiting_for = function(names)
      waited_for = names
      local shown, err = show_own { from = "frontend", body = { kind = messages.waiting_for, names = names } }
      if not shown then log_error(err) end
    end,
  }
end

return M
