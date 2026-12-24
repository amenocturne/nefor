-- The popups. One is open at a time: `state.popup.variant` names it, and its other fields
-- are its data. For each variant there is
--
--   views.<variant>  how it looks: what libs/tui/widget/popup.lua draws
--   keys.<variant>   what a key does while it is open. Returning nothing leaves the key to
--                    scrolling. Keys that are bound in keys.lua, such as Esc, never come here.
--
-- The two large ones have files of their own: model_picker.lua and inspector_popup.lua.
local popup_widget = require("libs.tui.widget.popup")
local picker_widget = require("libs.tui.widget.picker")
local envelope = require("core.envelope")
local chat_protocol = require("nefor.chat_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local common = require("frontend.chat.common")
local escape = require("frontend.chat.escape")
local inspector_popup = require("frontend.chat.inspector_popup")
local model_picker = require("frontend.chat.model_picker")
local opening = require("frontend.chat.opening")
local questions = require("frontend.chat.questions")
local sessions = require("frontend.chat.session_picker")
local STYLE = common.STYLE
local text = common.text
local with = common.with

local M = {}

local views = {
  model_picker = model_picker.view,
  node_inspector = inspector_popup.view,
}
local keys = {
  model_picker = model_picker.key,
  node_inspector = inspector_popup.key,
}

local function closed(state)
  return with(state, { popup = common.NONE })
end

-- === Messages and questions ===

function views.help(_state, _popup, help)
  return {
    title = "── help ──", style = STYLE.popup, width = "60%", height = "60%",
    children = { text(help(), nil, "word"), text("(Esc / Q / Enter to close)", STYLE.status_dim, "word") },
  }
end

local MESSAGE = {
  info    = { glyph = "ℹ", style = STYLE.popup },
  warning = { glyph = "⚠", style = STYLE.popup_warn },
  error   = { glyph = "✕", style = STYLE.status_danger },
}

local function message(_state, popup)
  local look = MESSAGE[popup.variant]
  return {
    title = (" %s %s %s "):format(popup.variant, look.glyph, popup.title), style = look.style,
    width = "60%", height = "50%",
    children = common.compact {
      common.markdown(popup.body),
      popup.source and text("from: " .. popup.source, STYLE.footer, "word"),
      text("Esc / Q to close", STYLE.status_dim, "word"),
    },
  }
end
views.info, views.warning, views.error = message, message, message

local function message_key(kind, state)
  if kind == "key.enter" or kind == "key.q" or kind == "key.Q" then return closed(state), {} end
end
keys.info, keys.warning, keys.error = message_key, message_key, message_key

function views.tool_permission(_state, popup)
  return {
    title = " permission requested · " .. popup.tool, style = STYLE.popup_warn, width = "60%", height = "50%",
    children = {
      text(popup.body, nil, "word"),
      text("[A]pprove   [D]eny   (Esc = deny)", STYLE.status_warn, "word"),
    },
  }
end

function keys.tool_permission(kind, state)
  if kind == "key.a" or kind == "key.A" or kind == "key.enter" then return questions.answer(state, true) end
  if kind == "key.d" or kind == "key.D" then return questions.answer(state, false) end
end

function views.terminate_workflow(_state, popup)
  local all = popup.scope == "all"
  local question = all and "Terminate every active MAG workflow, including the lead?"
    or "Terminate " .. popup.label .. "?"
  return {
    title = all and " terminate ALL workflows " or " terminate workflow ", style = STYLE.status_danger,
    width = "60%", height = "35%",
    children = {
      text(question, nil, "word"),
      text("Enter / Y confirm · Esc / N cancel", STYLE.status_warn, "word"),
    },
  }
end

function keys.terminate_workflow(kind, state)
  if kind == "key.n" or kind == "key.N" or kind == "key.q" or kind == "key.Q" then return closed(state), {} end
  if kind == "key.enter" or kind == "key.y" or kind == "key.Y" then
    return escape.confirm_termination(closed(state), state.popup)
  end
  return state, {}
end

-- === Lists to pick from ===

local function picker(popup, list)
  return {
    title = list.title, style = STYLE.popup, width = list.width, height = list.height,
    children = {
      picker_widget.view {
        rows = list.rows, cursor = popup.cursor, height = 12, line = list.line,
        row_style = STYLE.status, cursor_style = STYLE.cursor_row,
        empty = text(list.empty, STYLE.status_dim, "word"),
      },
      text(list.hint, STYLE.status_dim),
    },
  }
end

local function picked(state, rows)
  return rows[picker_widget.clamp(state.popup.cursor, #rows)]
end

-- Moves the cursor over `rows`. A key that does nothing in a list doesn't scroll it either.
local function move(kind, state, rows)
  local cursor = picker_widget.moved(kind, state.popup.cursor, #rows)
  if not cursor then return state, {} end
  return with(state, { popup = with(state.popup, { cursor = cursor }) }), {}
end

function views.rewind_picker(_state, popup)
  return picker(popup, {
    title = "── rewind to a prompt ──", width = "75%", height = "65%",
    rows = popup.prompts,
    line = function(prompt) return sessions.clip_preview(prompt.text, 72) end,
    empty = "No user prompts are available on this path.",
    hint = "↑/↓ select · Space rewind and edit · Esc cancel",
  })
end

-- Only Space rewinds. Enter sends prompts, and one too many must not rewind by accident.
function keys.rewind_picker(kind, state)
  local popup = state.popup
  local prompt = kind == "key.space" and picked(state, popup.prompts)
  if not prompt then return move(kind, state, popup.prompts) end

  local request_id = "chat-rewind-" .. envelope.uuid_lite()
  return with(escape.forget_presses(closed(state)), {
    rewind_request = { request_id = request_id, conversation_id = state.conversation_id },
    rewind_notice = "Rewinding…",
  }), {
    common.publish(conversation_protocol.rewind_request {
      request_id = request_id,
      conversation_id = state.conversation_id,
      message_id = prompt.message_id,
      expected_head = popup.expected_head,
    }),
  }
end

function views.session_picker(_state, popup)
  return picker(popup, {
    title = "── resume a session ──", width = "70%", height = "60%",
    rows = popup.sessions,
    line = function(saved)
      return ("%-12s  %s"):format(sessions.format_started_at(saved.started_at), sessions.clip_preview(saved.preview, 50))
    end,
    empty = "No saved sessions found.\nSessions live at " .. popup.root,
    hint = "↑/↓ select · Enter resume · Esc cancel",
  })
end

function keys.session_picker(kind, state)
  local saved = kind == "key.enter" and picked(state, state.popup.sessions)
  if saved then return opening.open(state, "resume", saved.id) end
  return move(kind, state, state.popup.sessions)
end

local LOGIN_TAG = {
  connected = "[connected]", login_required = "[log in]", login_in_progress = "[logging in]", error = "[error]",
}

-- `popup.mode` is "login" or "logout".
function views.login_picker(_state, popup)
  local name_width = 0
  for _, provider in ipairs(popup.providers) do name_width = math.min(20, math.max(name_width, #provider.name)) end
  local logout = popup.mode == "logout"
  return picker(popup, {
    title = logout and "── log out from provider ──" or "── log in to provider ──", width = "50%", height = "40%",
    rows = popup.providers,
    line = function(provider)
      local tag = LOGIN_TAG[provider.state] or ("[%s]"):format(provider.state)
      return ("%-" .. name_width .. "s  %s"):format(provider.name, tag)
    end,
    empty = logout and "No connected providers to log out from." or "No providers registered yet.",
    hint = "↑/↓ select · Enter " .. popup.mode .. " · Esc cancel",
  })
end

function keys.login_picker(kind, state)
  local popup = state.popup
  local provider = kind == "key.enter" and picked(state, popup.providers)
  if not provider then return move(kind, state, popup.providers) end
  local request = popup.mode == "logout" and chat_protocol.logout_requested or chat_protocol.login_requested
  return closed(state), { common.publish(request { provider = provider.name }) }
end

-- === The open popup ===

-- The name of its body, for scrolling it.
function M.scroll_key(popup)
  return "popup_" .. popup.variant
end

-- `help` returns what the help popup says.
function M.view(state, help)
  local popup = state.popup
  if not popup then return nil end
  local drawn = views[popup.variant](state, popup, help)
  drawn.scroll_key = M.scroll_key(popup)
  return popup_widget.view(drawn)
end

-- What a key does in the open popup: the next state and the effects. Nothing when the popup
-- has no use for the key.
function M.key(kind, state)
  local handle = keys[state.popup.variant]
  if handle then return handle(kind, state) end
end

return M
