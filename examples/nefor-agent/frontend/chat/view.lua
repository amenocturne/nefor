-- The whole screen, drawn from the state after every message:
--
--   transcript                 │ sidebar
--   what waits for the lead    │ (run_panel.lua)
--   completion list and input  │
--   status line                │
--
-- with a popup (popups.lua) and a notice over it. Only this file knows where things go; the
-- others return one widget each.
local chat_widget = require("libs.tui.widget.chat")
local prompt_widget = require("libs.tui.widget.prompt")
local toast_widget = require("libs.tui.widget.toast")
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local chat_format = require("frontend.chat.chat_format")
local entries = require("frontend.chat.entries")
local popups = require("frontend.chat.popups")
local queued_input = require("frontend.chat.queued_input")
local quit = require("frontend.chat.quit")
local run_panel = require("frontend.chat.run_panel")
local STYLE = common.STYLE
local compact = common.compact
local text = common.text

local M = {}

-- === The transcript ===

-- Each line is centered.
local function welcome_banner(lines)
  local rows = {}
  for i, line in ipairs(lines) do
    -- An align takes all the height it can get. Without the limit the first line would leave
    -- none for the others.
    rows[i] = tui.constrained { max_height = 1, child = tui.align { child = text(line, STYLE.status_dim) } }
  end
  return tui.align { child = tui.column { children = rows } }
end

local function thinking(state)
  local elapsed_ms = state.turn_started_at and clock.now_ms() - state.turn_started_at or 0
  if elapsed_ms < 1000 then return text("[thinking...]", STYLE.system) end
  return text("[thinking... " .. chat_format.humanize_duration_ms(elapsed_ms) .. "]", STYLE.system)
end

local function visible_entries(state)
  local visible = {}
  for _, entry in ipairs(state.entries) do
    if not entries.is_hidden(entry) and not queued_input.is_queued_entry(state, entry) then
      visible[#visible + 1] = entry
    end
  end
  return visible
end

-- `failed` hears why an entry could not be drawn, and a line says so in its place.
local function draw_entry(state, entry, place, failed)
  local drawn, result = pcall(entries.render, entry, place, state.expanded_details, false, state.raw_tool_id)
  if drawn then return result end
  result = tostring(result)
  failed(result)
  return text("couldn't draw this entry: " .. result:match("^[^\n]*"), STYLE.status_danger, "word")
end

local function transcript(state, banner, failed)
  local shown = visible_entries(state)
  local answering = state.in_flight ~= nil
  local list = chat_widget.view {
    key = "transcript",
    entries = shown,
    draw = function(entry, place) return draw_entry(state, entry, place, failed) end,
    look = function(entry)
      local raw = entry.id ~= nil and entry.id == state.raw_tool_id
      return (state.expanded_details and "expanded" or "collapsed") .. (raw and " raw" or "")
    end,
    last = state.awaiting_answer and not answering and thinking(state) or nil,
  }
  local fresh = #shown == 0 and not answering and not state.awaiting_answer
  if not fresh or #banner == 0 then return list end
  return tui.stack { children = { list, welcome_banner(banner) } }
end

-- What the person sent and the lead hasn't taken yet.
local function queued_message(state)
  for _, entry in ipairs(state.entries) do
    if queued_input.is_queued_entry(state, entry) then
      return tui.column {
        key = "queued-message",
        children = { entries.render(entry, 0, false, true, state.raw_tool_id) },
      }
    end
  end
end

-- === The input ===

local function input(state)
  local switching = state.opening ~= nil
  -- While the input has the focus the terminal keeps what is typed to it. A popup and the
  -- sidebar need those keys, so they take the focus away.
  local popup_needs_keys = state.popup and state.popup.variant ~= "help"
  local focused = not switching and not popup_needs_keys and state.focus == "prompt"
  local highlighted = focused or state.rewind_notice ~= nil
  return prompt_widget.view {
    -- The nefor program keeps this terminal alive between engines. Unmount the old draft
    -- before the new config can mount an input with the same key.
    key = switching and "inactive-input" or "input",
    focused = focused,
    -- An empty grey input looks broken, so it says how to get back to it.
    placeholder = state.focus == "sidebar" and "— Tab to return" or nil,
    style = highlighted and STYLE.input_border or STYLE.input_border_unfocused,
    completion = not switching and state.completion or nil,
    cursor_style = STYLE.cursor_row,
    empty_style = STYLE.status_dim,
  }
end

-- === The screen ===

local function waiting_text(state)
  return "[waiting for " .. state.waiting_for .. " to start…]"
end

-- Instead of everything else, until the session is open.
local function loading(state)
  local progress = state.waiting_for and waiting_text(state) or "[loading session…]"
  local warning = quit.warning_text(state, clock.now_ms())
  return text(warning and progress .. "  " .. warning or progress, STYLE.system)
end

-- An empty line above and below the chat. The sidebar has none, so its edge runs the full
-- height of the window.
local BLANK_ROW = tui.constrained { max_height = 1, child = tui.fill { char = " " } }

local function chat_column(state, options, failed)
  return tui.column {
    children = compact {
      BLANK_ROW,
      tui.expanded { child = transcript(state, options.banner, failed) },
      queued_message(state),
      state.waiting_for and text(waiting_text(state), STYLE.system, "word"),
      input(state),
      state.rewind_notice and text(state.rewind_notice, STYLE.popup, "word"),
      options.statusline(state),
      BLANK_ROW,
    },
  }
end

-- `options` has the `banner` of an empty chat, as a list of lines, the `statusline` of a
-- state, and `help`, which returns the text of the help popup. `opening` is set while the
-- session isn't open yet.
function M.build(options)
  return function(state, failed, opening)
    if opening or state.opening and state.opening.operation == "resume" then return loading(state) end

    local columns = { tui.expanded { child = chat_column(state, options, failed) } }
    if state.show_sidebar then
      columns[2] = run_panel.vertical_separator()
      columns[3] = run_panel.panel(state)
    end
    return tui.stack {
      children = compact {
        tui.row { children = columns },
        popups.view(state, options.help),
        toast_widget.view(state.toasts, clock.now_ms()),
      },
    }
  end
end

return M
