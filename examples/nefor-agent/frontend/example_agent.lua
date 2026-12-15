-- Config-side private chat composition. Prepare the cold projection before
-- connecting the TUI, using the same opening identity as the loop and recorder.
local event = require("core.event")
local envelope = require("core.envelope")
local replay = require("libs.sessions.replay")
local session = require("nefor.session_protocol")
local chat = require("nefor.chat_protocol")
local conversation = require("nefor.conversation_protocol")
local decode_owned = require("core.json_decode").owned
local cold_open = require("frontend.cold_open")
local routes = require("frontend.routes")
local restore = require("chat.restore_contract")
local live_preview = require("frontend.live_preview")
local frontend = require("frontend.init")
local outcomes = require("chat.switch_contract")

local M = {}
local screen = "nefor-tui"

function M.new(options)
  local api = assert(options.sessions)
  local validate_import = assert(options.validate_import)
  local shutdown = assert(options.shutdown)
  local peers, gate = assert(options.provider_peers), assert(options.tool_gate)
  local sources, projections = routes.live_routes(peers, gate)
  local preview = live_preview.new(peers, gate)
  local inspector = options.inspector
  local expected = options.expected_opening or {}
  local producer = api.producer_id()
  -- Replacement is explicit: initial cold resumes can also carry a request ID.
  local replacement = options.replacement == true
  if replacement then
    assert(expected.request_id ~= nil and replay.optional_id(expected.request_id), "replacement request ID required")
  end
  local imported_count, deferred = 0, {}
  local prepared
  local opening, active, stopped, retiring, flush, closed, deliver_local, terminal_failure, rejected_startup
  local opening_visible = expected.session_id ~= nil

  local terminal_receipt
  local function retire_terminal_receipt()
    local pending = terminal_receipt
    terminal_receipt = nil
    if pending and pending.cancel then pending.cancel() end
  end

  local function failed(message)
    nefor.log.error("Private frontend: " .. tostring(message))
  end

  local function close(code, reason)
    if closed then return end
    closed, stopped = true, true
    retire_terminal_receipt()
    if inspector then inspector.disconnect() end
    if code ~= 0 and reason then failed(reason) end
    shutdown(code)
  end

  local function finish_failure()
    if closed then return end
    -- On the normal path the relay has reaped the TUI and its terminal
    -- guard has run. The reason remains visible on the main screen.
    io.stderr:write("nefor: " .. terminal_failure:gsub("%c", " ") .. "\n")
    io.stderr:flush()
    close(1, terminal_failure)
  end

  local function report_replacement_failure(body, project)
    imported_count, prepared, opening, deferred, stopped = 0, nil, nil, {}, true
    terminal_failure = "Session switch failed: " .. body.message
    failed(terminal_failure)
    local ok, err = project { from = "frontend", body = {
      kind = outcomes.replacement_failed, producer_id = producer, request_id = body.request_id,
      operation = body.operation, session_id = body.session_id, message = body.message,
    } }
    if not ok then
      failed(err)
      finish_failure()
      return
    end
    -- Do not let a lost frame or a stuck renderer hold the failed engine
    -- open indefinitely. The wrapper still prints its error after cleanup.
    local scheduled = pcall(nefor.process.after, 2000, finish_failure)
    if not scheduled then finish_failure() end
  end

  local function display(entry, msg, deliver)
    if msg.body.session_id == nil or msg.body.session_id == active.session_id then deliver(entry) end
  end

  local function ready(identity, deliver)
    active = identity
    if options.exec then options.exec.opened(identity.session_id) end
    if inspector then inspector.lifecycle(session.session_start.kind, identity) end
    for _, item in ipairs(deferred) do display(item.entry, item.message, deliver) end
    deferred = {}
  end

  local function await_terminal_projection(identity, project)
    if not options.when_terminal_projection_ready then return end
    local pending = {}
    terminal_receipt = pending
    pending.cancel = options.when_terminal_projection_ready(identity, function(adopted, rows)
      if terminal_receipt ~= pending or not replay.same_opening(identity, adopted) then return end
      retire_terminal_receipt()
      if #rows == 0 then return end
      local receipt = restore.identity(identity)
      receipt.kind, receipt.runs = restore.terminal_mag, rows
      local sent, failure = project { from = "frontend", body = receipt }
      if not sent then failed(failure) end
    end)
  end

  local function fold(deliver, project, batch)
    deliver_local = project
    nefor.bus.on_fold(function(entry)
      if closed or retiring or flush then return end
      if entry.historical then
        -- Only the saved prefix can participate in the first opening.
        if not stopped and not active and not opening then imported_count = imported_count + 1 end
        return
      end
      local msg = event.decode(entry)
      if not msg or msg.decoded.type ~= "event" then return end
      if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= screen) then return end
      local body, kind, from = msg.body, msg.kind, msg.decoded.from
      local control = replay.bus_control(entry, msg.decoded)
      -- The shared example agent reports acquisition failures before any session
      -- exists. A private endpoint is not a registered NCP peer.
      if kind == chat.popup.kind and from == "startup" and entry.target == screen then
        opening_visible = true
        deliver(entry)
      elseif options.exec and kind == session.persistence_failed.kind and from == "sessions" then
        close(1, body.message)
      elseif stopped then
        return
      elseif kind == session.session_start.kind then
        if control ~= kind or active or opening or body.producer_id ~= producer
            or body.session_id ~= api.current_id() or body.request_id ~= expected.request_id then return end
        if body.from_resume then
          if not replay.same_opening(expected, body) then return end
          opening = msg.decoded
        elseif expected.session_id == nil and expected.resume_id == nil and imported_count == 0 then
          opening_visible = true
          deliver(entry)
          ready(body, deliver)
        end
      elseif kind == session.resume_ended.kind then
        if control ~= kind or not opening or not replay.retires_opening(opening.body, body) then return end
        local ok, err
        if prepared and body.replayed == imported_count and body.replayed == prepared.count then
          ok, err = batch(prepared.events)
        else
          err = "resume_done does not cover the prepared and imported prefix"
        end
        local identity = opening.body
        imported_count, prepared, opening = 0, nil, nil
        if not ok then
          deferred, stopped = {}, true
          failed(err)
          close(1, err)
          return
        end
        -- The terminal-run owner may not have folded this completion yet.
        await_terminal_projection(restore.identity(identity), project)
        ready(identity, deliver)
      elseif kind == session.session_end.kind then
        local current = active or (opening and opening.body)
        if control ~= kind or not replay.same_session(current, body) then return end
        retire_terminal_receipt()
        deliver(entry)
        if inspector then inspector.lifecycle(kind, body) end
        stopped, active, opening, prepared, imported_count, deferred = true, nil, nil, nil, 0, {}
      elseif kind == session.transition_failed.kind then
        if active or not replay.original_broadcast_step(entry) or from ~= "sessions"
            or body.producer_id ~= producer or body.request_id ~= expected.request_id
            or body.session_id ~= expected.session_id or body.resume_id ~= expected.resume_id
            or body._restore ~= nil or type(body.message) ~= "string" or body.message == "" then return end
        -- Acquisition failures and replay failures have different reserved
        -- shapes. A late acquisition failure cannot retire an open frame.
        local acquiring = not opening and api.current_id() == nil and replay.acquisition_failure(from, body)
          and (body.operation == "resume" or (replacement and body.operation == "new"))
        local reconstructing = opening and control == kind and body.operation == "resume"
          and body.before_activation == nil and replay.same_opening(opening.body, body)
        if not acquiring and not reconstructing then return end
        if options.exec then
          io.stderr:write("nefor: " .. body.message .. "\n")
          return close(acquiring and 2 or 1, body.message)
        end
        if acquiring then
          imported_count, prepared, opening, deferred, stopped = 0, nil, nil, {}, true
          rejected_startup = { session_id = body.session_id, producer_id = producer,
            request_id = body.request_id, resume_id = body.resume_id }
          opening_visible = true
          local ok, err = project { from = "frontend", body = {
            kind = outcomes.startup_rejected, attempt = rejected_startup, operation = body.operation,
            message = body.message,
          } }
          if not ok then close(1, tostring(err)) end
        elseif replacement then
          -- A runtime reconstruction failure is not an unopened rejection.
          report_replacement_failure(body, project)
        else
          imported_count, prepared, opening, deferred, stopped = 0, nil, nil, {}, true
        end
      elseif kind == conversation.inspector_reply_pending.kind then
        -- Carry the private result at its ordered marker, not as a bus row.
        if inspector and active and replay.original_broadcast_step(entry) then
          local wire = inspector.take_reply { from = from, body = body, original_broadcast_step = true }
          if wire then
            local ok, err = project(decode_owned(wire))
            if not ok then failed(err) end
          end
        end
      elseif not body._restore then
        local projected = active and preview(entry, msg, active.session_id)
        if projected then
          deliver(entry, projected)
        elseif sources[kind] and sources[kind](from, body, entry) then
          if active then
            display(entry, msg, deliver)
          else
            deferred[#deferred + 1] = { entry = entry, message = msg }
          end
        end
      end
    end)
  end

  local function request_flush(body, operation)
    retire_terminal_receipt()
    local id = api.current_id()
    if not id then
      close(operation == "quit" and 0 or 1, "Private frontend closed without an active session")
      return
    end
    flush = { request_id = body.request_id, session_id = id, operation = operation }
    -- Keep the FIFO barrier on the bus, but make this request recorder-only.
    -- A plugin can claim the sender name, not the entry's runtime target.
    body.session_id, body.producer_id = id, producer
    local sent, err = envelope.checked_emit_as("example-agent", "sessions", body)
    if not sent then
      failed(err)
      close(1, "Cannot request session flush")
    end
  end

  local model = assert(options.model)
  local view = model.view
  -- A resume can show its progress immediately. A boot-default view for
  -- /new would promise a session while the reducer still rejects submits.
  model.view = function(state)
    if opening_visible then return view(state) end
  end
  local frontend_options = {
    channel = assert(options.channel),
    exec = options.exec, fold = fold, display = projections,
    model = model, open_link = options.open_link,
    new_id = envelope.uuid_lite,
    on_flushed = function(receive)
      nefor.bus.on_event(session.flush_done.kind, function(entry)
        if not flush or closed or not replay.original_broadcast_step(entry) then return end
        local msg = event.decode(entry)
        if not msg or msg.kind ~= session.flush_done.kind or msg.decoded.type ~= "event"
            or msg.decoded.from ~= "sessions" or msg.body.producer_id ~= producer
            or msg.body.session_id ~= flush.session_id or msg.body.request_id ~= flush.request_id then return end
        if flush.operation == "quit" then
          if options.exec and not msg.body.error then return options.exec.flushed() end
          if msg.body.error then failed(msg.body.error) end
          close(msg.body.error and 1 or 0, "Terminal closed")
        else
          receive(msg.body)
        end
      end)
    end,
    publish = function(body)
      if body.kind == session.flush_requested.kind then
        request_flush(body, "handoff")
      elseif not retiring and not flush and active and not stopped then
        if body.kind == conversation.tool_result_request.kind then
          if inspector then inspector.publish_request { from = screen, body = body } end
        else
          envelope.emit_as(screen, nil, body)
        end
      end
    end,
    check_resume = function(id)
      if id ~= nil then return api.check_import(id, validate_import) end
    end,
    reject = function(request, failure)
      local ok, err = deliver_local { from = "frontend", body = {
        kind = outcomes.preflight_rejected, operation = "resume", producer_id = producer,
        request_id = request.request_id, session_id = request.resume, message = failure,
      } }
      if not ok then failed(err) end
    end,
    failed = function(message)
      retire_terminal_receipt()
      failed(message)
      if options.exec then
        options.exec.interrupt()
        close(1, tostring(message))
      elseif terminal_failure then finish_failure()
      elseif (flush or rejected_startup) and not closed and not retiring then close(1, tostring(message)) end
    end,
    -- The wrapper keeps the channel open until this engine exits, so a close
    -- means the wrapper or the TUI is gone: stop instead of running headless.
    lost = function(message)
      if options.exec then options.exec.interrupt() end
      failed(message)
      close(1, tostring(message))
    end,
    quit = function()
      if terminal_failure then
        finish_failure()
        return
      end
      -- The relay emits EOF only after forwarding the controller's last
      -- input (normally interrupt_all). Flush through that same bus FIFO.
      if not retiring and not flush and not closed then
        if not active and expected.session_id ~= nil then return close(0, "Terminal closed during resume") end
        request_flush(session.flush_requested { request_id = envelope.uuid_lite(), allow_empty_handoff = true }, "quit")
      end
    end,
    shutdown = function() close(0, "Session handoff") end,
    -- The ACK authorizes the flush, not retirement. The connector may still
    -- deliver old input already in its FIFO while the ACK is in flight.
    retire = function()
      retiring = true
      retire_terminal_receipt()
      if inspector then inspector.disconnect() end
    end,
    admit_switch = function(request)
      if retiring or flush or closed or type(request) ~= "table" or not replay.optional_id(request.resume)
          or request.request_id == nil or not replay.optional_id(request.request_id) then return end
      if active and not stopped and request.recover == nil
          and type(request.permission_mode) == "string" and request.permission_mode ~= "" then
        return { resume = request.resume, permission_mode = request.permission_mode, request_id = request.request_id }, "flush"
      end
      if rejected_startup and type(request.recover) == "table" and api.current_id() == nil
          and request.request_id ~= rejected_startup.request_id
          and replay.same_opening(rejected_startup, request.recover) then
        return { resume = request.resume, permission_mode = options.startup_mode, request_id = request.request_id }, "unopened"
      end
    end,
  }
  local function prepare_import(rows, opening_envelope, done_envelope, json_null)
    assert(replay.same_opening(expected, opening_envelope.body), "unexpected private startup identity")
    local events, err = cold_open.prepare(rows, opening_envelope, done_envelope, json_null)
    if not events then error(err, 0) end
    prepared = { count = #rows, events = events }
  end
  return {
    prepare_import = prepare_import,
    start = function() frontend.install(frontend_options) end,
  }
end

return M
