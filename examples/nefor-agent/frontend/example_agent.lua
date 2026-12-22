-- What reaches the chat from the bus, what the chat may send there, and how its
-- session opens and ends.
--
-- An engine runs one session, and the chat follows it:
--
--   waiting ── session_start ─────────────────────────────> active   a new session
--   waiting ── session_start ──> reading ── resume_done ──> active   a saved one
--   waiting, reading ── transition_failed ──> over                   it can't open
--   active ── session_end ──> over
--
-- What others report before the session is active is kept, and shown then. The
-- rows of a saved session are prepared before the terminal connects
-- (cold_open.lua) and shown all at once.
--
-- Leaving, for another session or for good, ends the engine. Before that the
-- recorder writes the rest of the session and says so (`flush`).

local event = require("core.event")
local envelope = require("core.envelope")
local replay = require("libs.sessions.replay")
local session = require("nefor.session_protocol")
local conversation = require("nefor.conversation_protocol")
local decode_owned = require("core.json_decode").owned
local cold_open = require("frontend.cold_open")
local routes = require("frontend.routes")
local messages = require("frontend.chat.opening_messages")
local live_preview = require("frontend.live_preview")
local frontend = require("frontend.init")

local M = {}

-- The name the chat has on the bus.
local SCREEN = "nefor-tui"
-- How long a failed engine waits for the terminal to close.
local CLOSE_TIMEOUT_MS = 2000

local function log_error(message)
  nefor.log.error("Private frontend: " .. tostring(message))
end

local function print_error(message)
  io.stderr:write("nefor: " .. message .. "\n")
  io.stderr:flush()
end

function M.new(options)
  local recorder, model = assert(options.sessions), assert(options.model)
  local providers, gate = assert(options.provider_peers), assert(options.tool_gate)
  local exec, inspector = options.exec, options.inspector
  local sources, projections = routes.live_routes(providers, gate)
  local preview = live_preview.new(providers, gate)
  local producer = recorder.producer_id()
  -- The session this engine was started to open; empty for a new one.
  local expected = options.expected_opening or {}
  -- Whether the terminal comes from another session's engine.
  local replacement = options.replacement == true
  if replacement then assert(expected.request_id, "replacement request ID required") end

  local phase = "waiting"
  local current          -- the session_start of the session being read or active
  local early = {}       -- what was reported before the session was active
  local prepared         -- a saved session's rows, ready to show: { count, events }
  local rows_seen = 0    -- how many saved rows the bus has carried
  local can_retry        -- the session was refused, and another may be opened
  local leaving          -- the terminal goes on to another engine
  local flush            -- what the recorder was asked to finish, and why
  local failure          -- why the engine ends once the terminal is closed
  local closed

  -- Set by the actor: show a message from the bus, one of our own, or many at
  -- once.
  local show, show_own, show_all

  -- === Ending the engine ===

  -- How the workflows of a saved session ended may still be on its way.
  local awaited_runs
  local function stop_awaiting_runs()
    local cancel = awaited_runs and awaited_runs.cancel
    awaited_runs = nil
    if cancel then cancel() end
  end

  local function close(code, reason)
    if closed then return end
    closed, phase = true, "over"
    stop_awaiting_runs()
    if inspector then inspector.disconnect() end
    if code ~= 0 and reason then log_error(reason) end
    options.shutdown(code)
  end

  local function close_with_failure()
    if closed then return end
    -- The terminal is back to normal by now, so the reason stays readable.
    print_error((failure:gsub("%c", " ")))
    close(1, failure)
  end

  local function end_session()
    phase, current, early, prepared, rows_seen = "over", nil, {}, nil, 0
  end

  -- Ask the recorder to finish writing. The bus keeps the order, so its answer
  -- comes after everything the chat sent before is written.
  local function request_flush(body, reason)
    stop_awaiting_runs()
    local id = recorder.current_id()
    if not id then
      return close(reason == "quit" and 0 or 1, "Private frontend closed without an active session")
    end
    flush = { request_id = body.request_id, session_id = id, reason = reason }
    body.session_id, body.producer_id = id, producer
    local sent, err = envelope.checked_emit_as("example-agent", "sessions", body)
    if not sent then
      log_error(err)
      close(1, "Cannot request session flush")
    end
  end

  -- === Opening the session ===

  local function show_report(entry, msg)
    if msg.body.session_id == nil or msg.body.session_id == current.session_id then show(entry) end
  end

  local function activate(started)
    phase, current = "active", started
    if exec then exec.opened(started.session_id) end
    if inspector then inspector.lifecycle(session.session_start.kind, started) end
    for _, report in ipairs(early) do show_report(report.entry, report.msg) end
    early = {}
    if model.on_open and not exec then envelope.emit_as(SCREEN, nil, model.on_open) end
  end

  -- lead-workflow reads the same rows, and may be done with them after the chat.
  local function await_saved_runs(opening)
    if not options.when_terminal_projection_ready then return end
    local waiting = {}
    awaited_runs = waiting
    waiting.cancel = options.when_terminal_projection_ready(opening, function(adopted, rows)
      if awaited_runs ~= waiting or not replay.same_opening(opening, adopted) then return end
      stop_awaiting_runs()
      if #rows == 0 then return end
      local shown, err = show_own { from = "frontend", body = { kind = messages.saved_runs, runs = rows } }
      if not shown then log_error(err) end
    end)
  end

  -- What the recorder reports about the session. `control` is the message's kind
  -- if the recorder itself wrote it just now, and nil otherwise.
  local on = {}

  on[session.session_start.kind] = function(entry, msg, control)
    local started = msg.body
    if control ~= msg.kind or phase ~= "waiting" or started.producer_id ~= producer
        or started.session_id ~= recorder.current_id() or started.request_id ~= expected.request_id then return end
    if started.from_resume then
      if replay.same_opening(expected, started) then phase, current = "reading", started end
    elseif not expected.session_id and not expected.resume_id and rows_seen == 0 then
      phase, current = "active", started
      show(entry)
      activate(started)
    end
  end

  on[session.resume_ended.kind] = function(_entry, msg, control)
    if control ~= msg.kind or phase ~= "reading" or not replay.retires_opening(current, msg.body) then return end
    local shown, err = nil, "resume_done does not cover the prepared and imported prefix"
    if prepared and msg.body.replayed == rows_seen and msg.body.replayed == prepared.count then
      shown, err = show_all(prepared.events)
    end
    if not shown then
      end_session()
      log_error(err)
      return close(1, err)
    end
    prepared, rows_seen = nil, 0
    await_saved_runs(current)
    activate(current)
  end

  on[session.session_end.kind] = function(entry, msg, control)
    if control ~= msg.kind or not replay.same_session(current, msg.body) then return end
    stop_awaiting_runs()
    show(entry)
    if inspector then inspector.lifecycle(msg.kind, msg.body) end
    end_session()
  end

  -- The recorder has no such session, or can't write one. Nothing is lost, so
  -- the person can try another.
  local function session_refused(message)
    end_session()
    can_retry = true
    local shown, err = show_own { from = "frontend", body = { kind = messages.session_rejected, message = message } }
    if not shown then close(1, tostring(err)) end
  end

  -- The saved session could not be read back. If another one was left for it,
  -- that one's engine is gone, and there is nothing to return to.
  local function reading_failed(message)
    end_session()
    if not replacement then return end
    failure = "Session switch failed: " .. message
    log_error(failure)
    local shown, err = show_own { from = "frontend", body = { kind = messages.replacement_failed } }
    if not shown then
      log_error(err)
      return close_with_failure()
    end
    -- The chat closes the terminal, and that calls `quit`. Don't count on it.
    local scheduled = pcall(nefor.process.after, CLOSE_TIMEOUT_MS, close_with_failure)
    if not scheduled then close_with_failure() end
  end

  on[session.transition_failed.kind] = function(entry, msg, control)
    local failed = msg.body
    local ours = { producer_id = producer, session_id = expected.session_id,
      request_id = expected.request_id, resume_id = expected.resume_id }
    if phase == "active" or not replay.original_broadcast_step(entry) or msg.decoded.from ~= "sessions"
        or (failed.message or "") == "" or not replay.same_opening(ours, failed) then return end
    local refused = phase == "waiting" and not recorder.current_id() and replay.acquisition_failure("sessions", failed)
      and (failed.operation == "resume" or (replacement and failed.operation == "new"))
    local unreadable = phase == "reading" and control == msg.kind and failed.operation == "resume"
      and failed.before_activation == nil
    if not refused and not unreadable then return end
    if exec then
      print_error(failed.message)
      return close(refused and 2 or 1, failed.message)
    end
    if refused then session_refused(failed.message) else reading_failed(failed.message) end
  end

  -- The text of a tool result the inspector asked for stays off the bus. A
  -- marker says when it is ready (libs/conversation-manager/inspector-transport).
  on[conversation.inspector_reply_pending.kind] = function(entry, msg)
    if not inspector or phase ~= "active" or not replay.original_broadcast_step(entry) then return end
    local wire = inspector.take_reply { from = msg.decoded.from, body = msg.body, original_broadcast_step = true }
    if not wire then return end
    local shown, err = show_own(decode_owned(wire))
    if not shown then log_error(err) end
  end

  -- Everything else: what the agents of a workflow are doing (live_preview.lua),
  -- and the messages routes.lua lists.
  local function report(entry, msg)
    local seen = phase == "active" and preview(entry, msg, current.session_id)
    if seen then return show(entry, seen) end
    local is_shown = sources[msg.kind]
    if not is_shown or not is_shown(msg.decoded.from, msg.body, entry) then return end
    if phase == "active" then return show_report(entry, msg) end
    early[#early + 1] = { entry = entry, msg = msg }
  end

  local function receive(entry)
    if closed or leaving or flush then return end
    if entry.historical then
      if phase == "waiting" then rows_seen = rows_seen + 1 end
      return
    end
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= SCREEN) then return end
    local msg = event.decode(entry)
    if not msg or msg.decoded.type ~= "event" then return end
    if exec and msg.kind == session.persistence_failed.kind and msg.decoded.from == "sessions" then
      return close(1, msg.body.message)
    end
    if phase == "over" then return end
    local handler = on[msg.kind]
    if handler then return handler(entry, msg, replay.bus_control(entry, msg.decoded)) end
    report(entry, msg)
  end

  -- === What the chat asks for ===

  local function publish(body)
    if body.kind == session.flush_requested.kind then return request_flush(body, "switch") end
    if phase ~= "active" or leaving or flush then return end
    if body.kind == conversation.tool_result_request.kind then
      if inspector then inspector.publish_request { from = SCREEN, body = body } end
      return
    end
    envelope.emit_as(SCREEN, nil, body)
  end

  -- `switched` hears that the session is written, when it was left for another.
  local function listen_for_flush(switched)
    nefor.bus.on_event(session.flush_done.kind, function(entry)
      if not flush or closed or not replay.original_broadcast_step(entry) then return end
      local msg = event.decode(entry)
      if not msg or msg.decoded.type ~= "event" or msg.decoded.from ~= "sessions" or msg.body.producer_id ~= producer
          or msg.body.session_id ~= flush.session_id or msg.body.request_id ~= flush.request_id then return end
      if flush.reason == "switch" then return switched(msg.body) end
      if exec and not msg.body.error then return exec.flushed() end
      if msg.body.error then log_error(msg.body.error) end
      close(msg.body.error and 1 or 0, "Terminal closed")
    end)
  end

  -- The terminal is closed: the person quit, or was told why the engine ends.
  local function quit()
    if failure then return close_with_failure() end
    if leaving or flush or closed then return end
    if phase ~= "active" and expected.session_id then return close(0, "Terminal closed during resume") end
    request_flush(session.flush_requested { request_id = envelope.uuid_lite(), allow_empty_handoff = true }, "quit")
  end

  -- A new session has nothing to show until it is open, and must not look ready.
  -- A saved one shows that it is loading.
  local view = model.view
  model.view = function(state)
    if expected.session_id or phase ~= "waiting" then return view(state) end
  end

  local parts = {
    channel = assert(options.channel),
    exec = exec, model = model, display = projections,
    open_link = options.open_link,
    new_id = envelope.uuid_lite,
    fold = function(show_entry, show_message, show_batch)
      show, show_own, show_all = show_entry, show_message, show_batch
      nefor.bus.on_fold(receive)
    end,
    publish = publish,
    quit = quit,
    on_flushed = listen_for_flush,

    -- Leaving for another session (switch.lua): whether that is possible now,
    -- and whether there is anything to write first.
    can_switch = function()
      if leaving or flush or closed then return end
      if phase == "active" then return "flush" elseif can_retry then return "unopened" end
    end,
    check_resume = function(id)
      if id ~= nil then return recorder.check_import(id, options.validate_import) end
    end,
    refuse = function(problem)
      local shown, err = show_own { from = "frontend", body = { kind = messages.switch_refused, message = problem } }
      if not shown then log_error(err) end
    end,
    retire = function()
      leaving = true
      stop_awaiting_runs()
      if inspector then inspector.disconnect() end
    end,
    shutdown = function() close(0, "Session handoff") end,

    -- Something could not be sent to the terminal.
    failed = function(message)
      stop_awaiting_runs()
      log_error(message)
      if exec then
        exec.interrupt()
        close(1, tostring(message))
      elseif failure then close_with_failure()
      elseif (flush or can_retry) and not leaving then close(1, tostring(message)) end
    end,
    -- The channel stays open until this engine exits. Without it nobody is
    -- there, so stop instead of running on unseen.
    lost = function(message)
      if exec then exec.interrupt() end
      log_error(message)
      close(1, tostring(message))
    end,
  }

  return {
    -- Build what a saved session will show, from its rows.
    prepare_import = function(rows, opening, done, json_null)
      assert(replay.same_opening(expected, opening.body), "unexpected private startup identity")
      local events, err = cold_open.prepare(rows, opening, done, json_null)
      if not events then return nil, err end
      prepared = { count = #rows, events = events }
      return true
    end,
    start = function() frontend.install(parts) end,
  }
end

return M
