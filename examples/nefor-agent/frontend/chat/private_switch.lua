-- What the chat does differently until its session accepts input.
--
-- An engine runs one session. When it opens a saved one, frontend/cold_open.lua
-- hands over everything the session said as one batch, collected here and
-- shown at once:
--
--   session_start ──> saved rows … ──> resume_done ──> the whole conversation
--
-- A session that can't open says so in a popup, and /new and /resume still
-- work: they leave for another engine (frontend/switch.lua). Before that and
-- without a session, the person can only type and quit.
--
-- `wrap` puts this around the reducer in controller.lua, which handles
-- everything else.

local session = require("nefor.session_protocol")
local chat = require("nefor.chat_protocol")
local common = require("frontend.chat.common")
local projection = require("frontend.chat.conversation_projection")
local controller = require("frontend.chat.controller")
local exit_controls = require("frontend.chat.exit_controls")
local messages = require("frontend.chat.opening_messages")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

local RETRY = { new = true, clear = true, resume = true }

local function is_input(kind)
  return kind:sub(1, 4) == "key." or kind:sub(1, 6) == "input."
    or kind:sub(1, 6) == "mouse." or kind == "scroll"
end

-- Add one saved row to what the finished conversation will show. Workflow
-- results have a place between the messages, so a session that has them is
-- drawn row by row; without them, the finished conversation is enough.
local function collect(saved, message, state)
  if message.kind == messages.saved_in_order then
    saved.timeline = { entries = {}, conversation_projection = saved.projection,
      provider = state.provider, model = state.model }
  elseif message.kind == messages.saved_notice then
    saved.notices[#saved.notices + 1] = message
  elseif saved.timeline then
    saved.timeline = controller.fold_cold_transcript(saved.timeline, message)
  else
    projection.fold_cold(saved.projection, message)
  end
end

local function present(saved, state)
  if saved.timeline then state = controller.present_cold_transcript(state, saved.timeline)
  else state = controller.present_cold_conversation(state, saved.projection) end
  for _, notice in ipairs(saved.notices) do state = controller.add_instruction_notice(state, notice) end
  return state
end

function M.wrap(update, slash)
  local saved     -- what was collected of the session being read back
  local broken    -- the saved session could not be shown
  local rejected  -- the session could not be opened

  -- Quitting tells the session to stop what it does. Here there is none.
  local function ctrl_c(message, state)
    local next_state, effects = update(message, state)
    local kept = {}
    for _, effect in ipairs(effects) do
      if effect.kind ~= "publish" then kept[#kept + 1] = effect end
    end
    return next_state, kept
  end

  -- What a key or a line does without a usable session. Nothing means the
  -- reducer handles it as always.
  local function input_without_session(message, state)
    local kind, opening = message.kind, state.opening
    if opening and opening.operation == "resume" then
      -- The screen shows only that it is loading.
      if kind == "key.ctrl_c" then return ctrl_c(message, state) end
      return exit_controls.reset(state), {}
    end
    if kind == "input.changed" then return nil end
    if opening then return state, {} end
    if state.session_id and not broken then return nil end

    local command = kind == "input.submit" and slash.parse(message.value)
    if rejected then
      local answers_popup = state.popup and kind:sub(1, 4) == "key." and kind ~= "key.ctrl_c" and kind ~= "key.ctrl_d"
      if RETRY[command] or answers_popup then return nil end
    end
    if kind == "key.ctrl_d" or command == "quit" or command == "exit" then return state, { { kind = "exit" } } end
    if kind == "key.ctrl_c" then return ctrl_c(message, state) end
    return state, {}
  end

  return function(message, state)
    local kind = message.kind
    if is_input(kind) then
      local next_state, effects = input_without_session(message, state)
      if next_state then return next_state, effects end

    elseif kind == messages.session_rejected then
      rejected = true
      return shallow_merge(state, { opening = NIL_SENTINEL, input_value = "", popup = {
        variant = "error", body = message.message,
        title = state.opening.startup and "Startup resume failed" or "Session switch failed",
      } }), {}
    elseif kind == messages.switch_refused then
      return controller.opening_failed(state, message.message), {}
    elseif kind == messages.replacement_failed then
      -- The last session's engine is gone, so nothing is left to return to.
      -- The engine prints why once the terminal is closed.
      return state, { { kind = "exit" } }

    elseif broken and kind ~= chat.exit_timeout.kind and kind ~= session.session_end.kind then
      return state, {}
    elseif saved and kind ~= session.resume_ended.kind then
      local ok, err = pcall(collect, saved, message, state)
      if ok then return state, {} end
      saved, broken = nil, true
      return controller.opening_failed(state, "Cannot restore conversation: " .. tostring(err)), {}
    end

    local next_state, effects = update(message, state)
    if kind == session.session_start.kind and message.from_resume then
      saved = { projection = projection.new(), notices = {} }
    elseif kind == session.resume_ended.kind then
      local ok, shown = pcall(present, saved, next_state)
      saved, broken = nil, not ok
      if not ok then
        return controller.opening_failed(state, "Cannot present conversation: " .. tostring(shown)), {}
      end
      next_state = shown
    end
    return next_state, effects
  end
end

return M
