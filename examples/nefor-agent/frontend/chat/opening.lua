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

local common = require("frontend.chat.common")
local new_state = require("frontend.chat.state").new
local conversations = require("frontend.chat.conversations")
local conversation = require("frontend.chat.conversation")
local quit = require("frontend.chat.quit")
local slash = require("frontend.chat.slash")
local transcript = require("frontend.chat.transcript")
local Entry = require("frontend.chat.entry")
local messages = require("frontend.chat.opening_messages")
local with = common.with
local NONE = common.NONE

local M = {}

-- Leave for another engine: a new session, or the saved one with this id. The
-- terminal shows the next engine's screen as soon as that one draws.
function M.open(state, operation, session_id)
  local request_id = "chat-transition-" .. require("core.envelope").uuid_lite()
  return with(state, {
    input_value = "",
    completion = NONE,
    popup = NONE,
    opening = { operation = operation, session_id = session_id, request_id = request_id },
  }), { { kind = "switch_session", request = { resume = session_id, request_id = request_id } } }
end

-- The session could not be opened, or could not be left for another one.
local function failed(state, reason)
  return transcript.push_entry(with(state, { opening = NONE }),
    Entry.error("Session switch failed", reason, true)), {}
end

function M.started(msg, state)
  local changes = { session_id = msg.session_id }
  if state.opening then
    changes.completion = NONE
    changes.opening = NONE
  end
  return with(state, changes), {}
end

-- === Until the session can be used ===

local QUIT = { quit = true, exit = true }
local RETRY = { new = true, clear = true, resume = true }

local function is_input(kind)
  return kind:match("^key%.") or kind:match("^input%.") or kind:match("^mouse%.") or kind == "scroll"
end

-- Quitting tells the session to stop what it does. Here there is none.
local function ctrl_c(message, state)
  local next_state, effects = quit.ctrl_c(message, state)
  local quits = #effects > 0
  return next_state, quits and { { kind = "exit" } } or {}
end

-- What a key or a line does without a session. Nothing means the same as always.
local function input_without_session(message, state)
  local kind, opening = message.kind, state.opening
  if opening and opening.operation == "resume" then
    -- The screen shows only that it is loading.
    if kind == "key.ctrl_c" then return ctrl_c(message, state) end
    return quit.reset(state), {}
  end
  if kind == "input.changed" then return nil end
  if opening then return state, {} end
  if state.session_id and not state.broken then return nil end

  local command = kind == "input.submit" and slash.parse(message.value)
  if kind == "key.ctrl_c" then return ctrl_c(message, state) end
  if kind == "key.ctrl_d" or QUIT[command] then return state, { { kind = "exit" } } end
  local answers_popup = state.popup and kind:match("^key%.")
  if state.refused and (RETRY[command] or answers_popup) then return nil end
  return state, {}
end

-- === A saved session ===

-- Add one saved row to what the finished conversation will show. Workflow results have a
-- place between the messages, so a session that has them is drawn row by row; without them,
-- the finished conversation is enough.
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

local function show_saved(message, state)
  local saved = { conversations = conversations.new(), notices = {} }
  for _, frame in ipairs(message.frames) do collect(saved, frame.body, state) end
  state = M.started(message, state)
  if saved.timeline then state = conversation.show_replayed_rows(state, saved.timeline)
  else state = conversation.show_saved(state, saved.conversations) end
  for _, notice in ipairs(saved.notices) do state = transcript.add_instruction_file(state, notice) end
  return state
end

local on = {}

-- The rows were checked when the session was opened, so this fails only when the chat has a
-- bug. The person can then still quit.
on[messages.saved_conversation] = function(message, state)
  local ok, shown = pcall(show_saved, message, state)
  if ok then return shown, {} end
  return failed(with(state, { broken = true }), "Cannot restore conversation: " .. tostring(shown))
end

on[messages.session_rejected] = function(message, state)
  return with(state, {
    refused = true, opening = NONE, input_value = "",
    popup = {
      variant = "error", body = message.message,
      title = state.opening.startup and "Startup resume failed" or "Session switch failed",
    },
  }), {}
end

on[messages.switch_refused] = function(message, state)
  return failed(state, message.message)
end

on[messages.waiting_for] = function(message, state)
  local names = table.concat(message.names, ", ")
  return with(state, { waiting_for = names ~= "" and names or NONE }), {}
end

-- === Around the reducer ===

function M.wrap(update)
  return function(message, state)
    if is_input(message.kind) then
      local next_state, effects = input_without_session(message, state)
      if next_state then return next_state, effects end
    elseif on[message.kind] then
      return on[message.kind](message, state)
    elseif state.broken then
      return state, {}
    end
    return update(message, state)
  end
end

return M
