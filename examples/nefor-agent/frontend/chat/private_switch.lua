-- Wrap the chat reducer for a wrapper-managed session switch. Accumulate the
-- cold conversation for one opening and present it when that opening commits;
-- do not let an incomplete restore replace the visible conversation.

local session = require("nefor.session_protocol")
local chat = require("nefor.chat_protocol")
local Entry = require("frontend.chat.entry")
local conversation = require("nefor.conversation_protocol")
local projection = require("frontend.chat.conversation_projection")
local controller = require("frontend.chat.controller")
local exit_controls = require("frontend.chat.exit_controls")
local replay = require("libs.sessions.replay")
local restore = require("frontend.chat.restore_contract")
local outcomes = require("frontend.chat.switch_contract")
local terminal_mag = require("nefor.terminal_mag")
local M = {}

local function copy(t)
  local out = {}
  for key, value in pairs(t) do out[key] = value end
  return out
end

local function present_notices(state, notices)
  local entries = copy(state.entries)
  local seen = copy(state.instruction_notice_ids or {})
  for _, notice in ipairs(notices) do
    if not seen[notice.notice_id] then
      entries[#entries + 1] = Entry.agents_md(notice.path, notice.dir, notice.text, notice.notice_id)
      seen[notice.notice_id] = true
    end
  end
  local next_state = copy(state)
  next_state.entries, next_state.instruction_notice_ids = entries, seen
  return next_state
end

local function present(state, pending)
  local screen = pending.timeline and controller.present_cold_transcript(state, pending.timeline)
    or controller.present_cold_conversation(state, pending.projection)
  return present_notices(screen, pending.notices)
end

local function local_ctrl_c(update, message, state)
  local next_state, effects = update(message, state)
  local local_effects = {}
  for _, effect in ipairs(effects) do
    if effect.kind == "exit" or effect.kind == "dispatch_after" then
      local_effects[#local_effects + 1] = effect
    end
  end
  return next_state, local_effects
end

function M.wrap(update, slash)
  local pending, failed, terminating, rejected_startup, terminal_opening
  return function(message, state)
    local kind, source = message.kind or "", message._event_source
    if terminating then return state, {} end
    if kind == restore.terminal_mag then
      if source ~= "frontend" or failed or pending or state.pending_session_transition
          or message._restore ~= nil or not replay.same_opening(terminal_opening, message)
          or message.session_id ~= state.session_id or message.producer_id ~= state.session_producer_id
          or message.resume_id ~= state.completed_resume_id or not terminal_mag.valid_rows(message.runs) then
        return state, {}
      end
      terminal_opening = nil
      return controller.present_cold_terminal_runs(state, message.runs), {}
    end
    if kind == outcomes.startup_rejected then
      local attempt = message.attempt
      if source ~= "frontend" or pending or type(attempt) ~= "table" then return state, {} end
      local operation = message.operation
      if operation == "resume" then
        if attempt.session_id == nil or not replay.optional_id(attempt.session_id)
            or not replay.optional_id(attempt.resume_id) then return state, {} end
      elseif operation ~= "new" or attempt.session_id ~= nil or attempt.resume_id ~= nil then
        return state, {}
      end
      if attempt.producer_id == nil or not replay.optional_id(attempt.producer_id)
          or attempt.request_id == nil or not replay.optional_id(attempt.request_id)
          or message.message == nil or not replay.optional_id(message.message) then return state, {} end
      local request = state.pending_session_transition
      if request then
        local previous = rejected_startup and rejected_startup.producer_id or state.session_producer_id
        if attempt.request_id ~= request.request_id or operation ~= request.operation
            or attempt.session_id ~= request.session_id or attempt.producer_id == previous then return state, {} end
        -- This is a new engine's refusal, not an ordinary preflight rejection
        -- from the old active engine. Keep the display but retire its identity.
        state = copy(state)
        state.pending_session_transition, state.session_producer_id, state.session_id = nil, nil, nil
        if request.operation == "new" then state.input_value = "" end
      elseif rejected_startup or state.session_producer_id ~= nil or operation ~= "resume" then
        return state, {}
      end
      rejected_startup = attempt
      local title = request and not request.startup and "Session switch failed" or "Startup resume failed"
      local popup = chat.popup { level = "error", title = title, message = message.message }
      popup._event_source = "startup"
      return update(popup, state)
    end
    if kind == outcomes.preflight_rejected or kind == outcomes.replacement_failed then
      local request = state.pending_session_transition
      if source ~= "frontend" or not request or not request.request_id
          or message.request_id ~= request.request_id or message.operation ~= request.operation
          or message.session_id ~= request.session_id or not message.producer_id
          or not replay.optional_id(message.producer_id) or not message.message
          or not replay.optional_id(message.message) then return state, {} end
      if kind == outcomes.preflight_rejected then
        local producer = rejected_startup and rejected_startup.producer_id or state.session_producer_id
        if request.operation ~= "resume" or message.producer_id ~= producer then return state, {} end
        return update(session.transition_failed {
          operation = "resume", before_activation = true, request_id = request.request_id,
          session_id = request.session_id, producer_id = message.producer_id, message = message.message,
        }, state)
      end
      if message.producer_id == state.session_producer_id then return state, {} end
      -- Do not tell the ordinary reducer this was a recoverable rejection.
      -- The old engine is gone. Exit locally; the engine reports after drain.
      terminating = true
      return state, { { kind = "exit" } }
    end
    if kind == session.transition_failed.kind then return state, {} end
    local control = replay.frame_control(source, message)
    local function fail(reason)
      local body = session.transition_failed(pending.opening)
      body.operation, body.message, body._event_source = "resume", reason, "sessions"
      pending, failed = nil, true
      return update(body, state)
    end

    if message._restore ~= nil or kind == restore.notice or kind == restore.failed then
      if pending and type(message._restore) == "table" and replay.same_opening(pending.opening, message._restore) then
        if source == "frontend" and kind == restore.graph_timeline and not pending.started then
          pending.started = true
          pending.timeline = { entries = {}, conversation_projection = pending.projection,
            replay_mode = true, provider = state.provider, model = state.model }
        elseif (source == "conversation-manager" and kind == conversation.fact_recorded.kind)
            or (pending.timeline and source == "engine" and kind == chat.graph_result_appended.kind) then
          pending.started = true
          if pending.timeline then
            local ok, next_state = pcall(controller.fold_cold_transcript, pending.timeline, message)
            if not ok then return fail("Cannot restore conversation: " .. tostring(next_state)) end
            pending.timeline = next_state
          else
            local ok, err = pcall(projection.fold_cold, pending.projection, message)
            if not ok then return fail("Cannot restore conversation: " .. tostring(err)) end
          end
        elseif source == "engine" and kind == restore.notice then
          pending.notices[#pending.notices + 1] = message
        elseif source == "frontend" and kind == restore.failed then
          return fail(message.message)
        end
      end
      return state, {}
    end

    if kind == session.resume_ended.kind then
      if not pending or control ~= kind or not replay.same_opening(pending.opening, message) then return state, {} end
      local next_state, effects = update(message, state)
      if next_state.resume_opening then return state, {} end
      local ok, restored = pcall(present, next_state, pending)
      if not ok then return fail("Cannot present conversation: " .. tostring(restored)) end
      terminal_opening, pending = pending.opening, nil
      return restored, effects
    end

    if control ~= kind and (kind == session.session_start.kind or kind == session.session_end.kind) then return state, {} end
    local request = state.pending_session_transition
    local switching = request ~= nil
    -- Enter can persist history or create optimistic state even when the
    -- engine would discard its frame. Admit at reduction, not at effect send.
    local user_action = kind:sub(1, 4) == "key." or kind:sub(1, 6) == "input."
      or kind:sub(1, 6) == "mouse." or kind == "scroll"
    if (pending or (request and request.operation == "resume")) and user_action then
      if kind ~= "key.ctrl_c" then return exit_controls.reset(state), {} end
      return local_ctrl_c(update, message, state)
    end
    if pending and control ~= session.session_end.kind and kind ~= chat.exit_timeout.kind then
      return state, {}
    end
    if user_action and (switching or failed or state.session_producer_id == nil) and kind ~= "input.changed" then
      -- A handoff already owns shutdown. Otherwise permit a local quit
      -- without an interrupt to a session that isn't open for input.
      if not switching then
        local command = kind == "input.submit" and slash.parse(message.value or "")
        local recovery = rejected_startup and (command == "new" or command == "clear" or command == "resume"
          or (state.popup and kind:sub(1, 4) == "key." and kind ~= "key.ctrl_c" and kind ~= "key.ctrl_d"))
        if recovery then
          -- The ordinary reducer still owns popup dismissal and the resume picker.
        elseif kind == "key.ctrl_d" or command == "quit" or command == "exit" then
          return state, { { kind = "exit" } }
        elseif kind == "key.ctrl_c" then
          return local_ctrl_c(update, message, state)
        else
          return state, {}
        end
      else
        return state, {}
      end
    end
    if failed and control ~= session.session_start.kind and control ~= session.session_end.kind
        and kind ~= "input.changed" and kind ~= chat.exit_timeout.kind then return state, {} end

    local next_state, effects = update(message, state)
    if control == session.session_end.kind and next_state.session_producer_id ~= state.session_producer_id then
      terminal_opening = nil
      if not switching then
        next_state = copy(next_state)
        next_state.input_value = ""
      end
    end
    if control == session.session_start.kind and next_state.session_producer_id ~= state.session_producer_id then
      failed, rejected_startup, terminal_opening = nil, nil, nil
      -- The terminal outlives the engine. Provider status for this opening
      -- is delivered after its lifecycle frames by the private frontend.
      next_state = copy(next_state)
      next_state.auth = {}
      if request and request.operation == "new" and not next_state.pending_session_transition then
        -- Accepting /new already cleared the old prompt. Keep edits made
        -- since then as a local draft, with the same value in the terminal
        -- widget. Never carry a submit or replay individual edits.
        next_state.input_value = state.input_value
      end
      if next_state.resume_opening then
        pending = { opening = restore.identity(message), projection = projection.new(), notices = {} }
      end
    elseif pending and not next_state.resume_opening then
      pending = nil
    end

    -- Keep slash completion and picker behavior in the TUI's Lua. Send the
    -- chosen session, request ID and optional rejection recovery privately.
    -- The nefor program starts the next engine with its own launch flags, so
    -- a mode changed in this session does not carry over.
    for index, effect in ipairs(effects) do
      if effect.kind == "session_switch" then
        effects[index] = { kind = "emit", body = { next_session = {
          resume = effect.session_id,
          request_id = effect.request_id,
          recover = rejected_startup,
        } } }
      end
    end
    return next_state, effects
  end
end

return M
