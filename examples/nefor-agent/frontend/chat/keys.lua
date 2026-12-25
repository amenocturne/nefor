-- What every key does, and the help popup, which is made from the same lists.
--
-- A key goes to the first of these that has a use for it:
--
--   1. the keys that always do the same (`always` below)
--   2. the open popup (popups.lua)
--   3. the completion list of the prompt
--   4. the sidebar, when it has the focus (sidebar.lua)
--   5. scrolling (`scrolling` below)
--
-- Letters go to none of them while the input has the focus: the terminal types them. The
-- prompt gets those that the terminal sent before it knew of the focus.
--
-- A list has bindings. Each says which keys it is for (`on`), what they do (`run`) and its lines
-- in the help popup (`help`). One without `run` is for keys that are handled elsewhere.
local common = require("frontend.chat.common")
local escape = require("frontend.chat.escape")
local popups = require("frontend.chat.popups")
local prompt = require("frontend.chat.prompt")
local questions = require("frontend.chat.questions")
local quit = require("frontend.chat.quit")
local sidebar = require("frontend.chat.sidebar")
local with = common.with
local NONE = common.NONE

local M = {}

-- === Keys that always do the same ===

local function toggle_details(_msg, state)
  local expanded = not state.expanded_details
  return with(state, {
    expanded_details = expanded,
    raw_tool_id = expanded and state.raw_tool_id or NONE,
  }), {}
end

local function toggle_raw(_msg, state)
  if not state.expanded_details then return state, {} end
  local _, call = state.entries:find("tool call")
  if not call then return state, {} end
  return with(state, { raw_tool_id = state.raw_tool_id == call.id and NONE or call.id }), {}
end

local function open_help(_msg, state)
  if state.input_value ~= "" or questions.on_screen(state) then return state, {} end
  return with(state, { popup = { variant = "help" } }), {}
end

local always = {
  { help = { { "Enter", "send message" }, { "Shift+Enter", "insert newline" } } },
  { on = { "key.escape" }, run = escape.pressed, help = {
    { "Esc", "steer queued message after current LLM exchange" },
    { "Esc Esc", "rewind when idle; stop lead and restore queued text when active" },
    { "Esc Esc Esc", "stop the active lead turn and all running workflows" },
  } },
  { on = { "key.ctrl_b" }, run = sidebar.toggle, help = { { "Ctrl+B", "toggle sidebar" } } },
  { on = { "key.tab", "key.shift_tab" }, run = sidebar.toggle_focus,
    help = { { "Tab", "focus sidebar ↔ prompt; Shift+Tab does the same" } } },
  { on = { "key.ctrl_o" }, run = toggle_details,
    help = { { "Ctrl+O", "expand/collapse tool calls + reasoning" } } },
  { on = { "key.ctrl_r" }, run = toggle_raw, help = { { "Ctrl+R", "reveal raw for latest expanded tool" } } },
  { on = { "key.?", "key.shift_?" }, run = open_help, help = { { "?", "this help (when input empty)" } } },
  { on = { "key.ctrl_c" }, run = quit.ctrl_c, help = { { "Ctrl+C ×2", "quit" } } },
  { on = { "key.ctrl_d" }, run = quit.ctrl_d, help = { { "Ctrl+D", "quit" } } },
}

-- === Scrolling ===
--
-- An open popup, or the transcript when none is open.

local function scrolled_part(state)
  return state.popup and popups.scroll_key(state.popup) or "transcript"
end

local function scroll_line(msg, state)
  -- In an empty input the arrows go through the earlier prompts.
  local changed = not state.popup and prompt.take(msg, state)
  if changed then return changed, {} end
  return state, { common.scroll_by(scrolled_part(state), msg.kind == "key.up" and -1 or 1) }
end

local function scroll_page(msg, state)
  return state, { common.scroll_by(scrolled_part(state), msg.kind == "key.pageup" and -10 or 10) }
end

local function scroll_to_start(_msg, state)
  return state, { common.scroll_to(scrolled_part(state), 0) }
end

local function scroll_to_end(_msg, state)
  local effects = { common.scroll_to_end(scrolled_part(state)) }
  if not state.popup or not state.popup.unseen then return state, effects end
  return with(state, { popup = with(state.popup, { unseen = false }) }), effects
end

local scrolling = {
  { on = { "key.up", "key.down" }, run = scroll_line,
    help = { { "Up / Down", "scroll transcript by one line" } } },
  { on = { "key.pageup", "key.pagedown" }, run = scroll_page,
    help = { { "PgUp / PgDn", "scroll transcript by one page" } } },
  { on = { "key.home" }, run = scroll_to_start, help = {} },
  { on = { "key.end" }, run = scroll_to_end, help = { { "Home / End", "jump to top / bottom of the transcript, or of the line you type" } } },
}

-- === A key is pressed ===

-- What each key of a list does.
local function by_key(bindings)
  local actions = {}
  for _, binding in ipairs(bindings) do
    for _, key in ipairs(binding.on or {}) do
      assert(not actions[key], "two key bindings are for " .. key)
      actions[key] = binding.run
    end
  end
  return actions
end

local ALWAYS, SIDEBAR, SCROLLING = by_key(always), by_key(sidebar.keys), by_key(scrolling)

function M.pressed(msg, state)
  local kind = msg.kind
  if ALWAYS[kind] then return ALWAYS[kind](msg, state) end
  if state.popup then
    local next_state, effects = popups.key(kind, state)
    if next_state then return next_state, effects end
  end
  if state.completion then
    local next_state = prompt.take(msg, state)
    if next_state then return next_state, {} end
  end
  if state.focus == "sidebar" and not state.popup and SIDEBAR[kind] then return SIDEBAR[kind](msg, state) end
  if SCROLLING[kind] then return SCROLLING[kind](msg, state) end
  return prompt.type_late(kind, state) or state, {}
end

-- === The help popup ===

function M.help()
  local lines = { "Keys:" }
  local function add(label, what)
    lines[#lines + 1] = "  " .. label .. (" "):rep(13 - utf8.len(label)) .. what
  end
  local function add_all(bindings)
    for _, binding in ipairs(bindings) do
      for _, line in ipairs(binding.help) do add(line[1], line[2]) end
    end
  end

  add_all(always)
  -- The keys of the sidebar are on one line.
  local parts = {}
  for _, binding in ipairs(sidebar.keys) do
    for _, line in ipairs(binding.help) do parts[#parts + 1] = line[1] .. " " .. line[2] end
  end
  add("(sidebar)", table.concat(parts, " · "))
  add_all(scrolling)
  return table.concat(lines, "\n")
end

return M
