-- Opening a session, and what the chat does differently until it accepts input.
--
-- An engine runs one session. /new and /resume leave it for another engine
-- (`open` here, frontend/session.lua does it), and `state.opening` is set from then
-- on. When that engine opens a saved session, frontend/saved_session.lua sends
-- the rows the chat needs in one private message, shown at once:
--
--   saved rows -> frontend.saved_session -> saved_conversation -> transcript
--
-- A session that can't open says so in a popup, and /new and /resume still
-- work. Before that and without a session, the person can only type and quit.
--
-- `wrap` puts this around the reducer in controller.lua, which handles
-- everything else.

local chat = require("nefor.chat_protocol")
local common = require("frontend.chat.common")
local new_state = require("frontend.chat.state").new
local conversations = require("frontend.chat.conversations")
local conversation = require("frontend.chat.conversation")
local quit = require("frontend.chat.quit")
local transcript = require("frontend.chat.transcript")
local Entry = require("frontend.chat.entry")
local messages = require("frontend.chat.opening_messages")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- Leave for another engine: a new session, or the saved one with this id. The
-- terminal shows the next engine's screen as soon as that one draws.
function M.open(state, operation, session_id)
  local request_id = "chat-transition-" .. require("core.envelope").uuid_lite()
  return shallow_merge(state, {
    input_value = "",
    completion = NIL_SENTINEL,
    popup = NIL_SENTINEL,
    opening = { operation = operation, session_id = session_id, request_id = request_id },
  }), { { kind = "switch_session", request = { resume = session_id, request_id = request_id } } }
end

-- The session could not be opened, or could not be left for another one.
local function failed(state, reason)
  return transcript.push_entry(shallow_merge(state, { opening = NIL_SENTINEL }),
    Entry.error("Session switch failed", reason, true)), {}
end

function M.started(msg, state)
  local changes = { session_id = msg.session_id }
  if state.opening then
    changes.completion = NIL_SENTINEL
    changes.opening = NIL_SENTINEL
  end
  return shallow_merge(state, changes), {}
end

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
    saved.timeline = new_state {
      conversations = saved.conversations, provider = state.provider, model = state.model,
    }
  elseif message.kind == messages.saved_notice then
    saved.notices[#saved.notices + 1] = message
  elseif saved.timeline then
    saved.timeline = conversation.replay_saved_row(saved.timeline, message)
  else
    conversations.add_saved_fact(saved.conversations, message)
  end
end

local function present(saved, state)
  if saved.timeline then state = conversation.show_replayed_rows(state, saved.timeline)
  else state = conversation.show_saved(state, saved.conversations) end
  for _, notice in ipairs(saved.notices) do state = transcript.add_instruction_file(state, notice) end
  return state
end

function M.wrap(update, slash)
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
      return quit.reset(state), {}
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
    elseif kind == messages.waiting_for then
      local names = table.concat(message.names, ", ")
      return shallow_merge(state, { waiting_for = names ~= "" and names or NIL_SENTINEL }), {}
    elseif kind == messages.switch_refused then
      return failed(state, message.message)

    elseif broken and kind ~= chat.exit_timeout.kind then
      return state, {}
    elseif kind == messages.saved_conversation then
      local function restore()
        local saved = { conversations = conversations.new(), notices = {} }
        for _, frame in ipairs(message.frames) do collect(saved, frame.body, state) end
        return present(saved, M.started(message, state))
      end
      -- The rows were checked when the session was opened, so this doesn't fail unless
      -- the chat has a bug. Then the person can still quit or open another session.
      local ok, shown = pcall(restore)
      if ok then return shown, {} end
      broken = true
      return failed(state, "Cannot restore conversation: " .. tostring(shown))
    end
    return update(message, state)
  end
end

return M
