-- The whole screen, drawn from the state after every message:
--
--   transcript                 │ sidebar
--   what waits for the lead    │ (run_panel.lua)
--   completion list and input  │
--   status line                │
--
-- with a popup (popups.lua) and a notice over it. Only this file knows where
-- things go; the others return one widget each.

local chat_widget   = require("libs.tui.widget.chat")
local prompt_widget = require("libs.tui.widget.prompt")
local toast_widget  = require("libs.tui.widget.toast")
local tui = require("libs.tui.primitives")
local common      = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local chat_format = require("frontend.chat.chat_format")
local entries_mod = require("frontend.chat.entries")
local queued_input = require("frontend.chat.queued_input")
local run_panel   = require("frontend.chat.run_panel")
local popups      = require("frontend.chat.popups")
local controller  = require("frontend.chat.controller")
local quit = require("frontend.chat.quit")

local STYLE   = common.STYLE
local compact = common.compact
local CURSOR_ROW_STYLE = common.CURSOR_ROW_STYLE

local M = {}

local function thinking_widget(state)
  if not state.awaiting_answer then return nil end
  if state.in_flight ~= nil then return nil end
  local elapsed_ms = state.turn_started_at and (clock.now_ms() - state.turn_started_at) or 0
  local duration = chat_format.humanize_duration_ms(elapsed_ms)
  local body = elapsed_ms >= 1000
    and string.format("[thinking... %s]", duration)
    or  "[thinking...]"
  return tui.text { content = body, style = STYLE.system, wrap = "none" }
end

local function transcript_entries(state)
  local visible = {}
  for _, entry in ipairs(state.entries) do
    if not entries_mod.is_hidden(entry) and not queued_input.is_queued_entry(state, entry) then
      visible[#visible + 1] = entry
    end
  end
  return visible
end

local function queued_message(state)
  for _, entry in ipairs(state.entries) do
    if queued_input.is_queued_entry(state, entry) then
      return tui.column {
        key = "queued-message",
        gap = 0,
        children = { entries_mod.render(entry, 0, false, true, state.raw_tool_id) },
      }
    end
  end
  return nil
end

-- `failed` hears why an entry could not be drawn, and a line says so in its place.
-- Without it the error goes to the caller, as in tests.
local function draw_entry(state, entry, place, failed)
  local function draw() return entries_mod.render(entry, place, state.expanded_details, false, state.raw_tool_id) end
  if not failed then return draw() end
  local drawn, result = pcall(draw)
  if drawn then return result end
  result = tostring(result)
  failed(result)
  return tui.text { content = "couldn't draw this entry: " .. result:match("^[^\n]*"), style = STYLE.status_danger, wrap = "word" }
end

local function transcript(state, statusline, failed)
  local empty_view
  if state.in_flight == nil and not state.awaiting_answer then
    empty_view = statusline.welcome_banner
  end
  return chat_widget.view({
    key          = "transcript",
    entries      = function() return transcript_entries(state) end,
    render_entry = function(e, i) return draw_entry(state, e, i, failed) end,
    -- A change to an entry puts a new entry in the list, so each is drawn once.
    entry_look   = function(e)
      return (state.expanded_details and "expanded" or "collapsed")
        .. (e.id ~= nil and e.id == state.raw_tool_id and " raw" or "")
    end,
    append       = thinking_widget(state),
    empty_view   = empty_view,
  })
end

local function render(state, statusline, slash, failed, opening)
  local waiting = state.waiting_for and "[waiting for " .. state.waiting_for .. " to start…]"
  if opening or state.opening and state.opening.operation == "resume" then
    local warning = quit.warning_text(state, clock.now_ms())
    local progress = (waiting or "[loading session…]") .. (warning and "  " .. warning or "")
    return tui.text { content = progress, style = STYLE.system, wrap = "none" }
  end
  -- While the input has the focus the terminal keeps what is typed to it. A
  -- popup and the sidebar need those keys, so they take the focus away.
  local popup_owns_keys = state.popup and state.popup.variant ~= "help"
  local switching = state.opening ~= nil
  local input_focused = not switching and not popup_owns_keys
    and state.focus ~= "sidebar"
  local input_border_style = input_focused and STYLE.input_border or STYLE.input_border_unfocused
  if state.rewind_notice ~= nil then input_border_style = STYLE.popup_user end
  -- An empty grey input looks broken, so it says how to get back to it.
  local prompt_placeholder
  if not input_focused and state.focus == "sidebar" then
    prompt_placeholder = "— Tab to return"
  end
  local input_field = prompt_widget.view({
    state          = {
      completion = not switching and state.completion or nil,
    },
    -- The nefor program keeps this terminal alive between engines. Unmount the
    -- old draft before the new config can mount an input with the same key.
    key             = switching and "inactive-input" or "input",
    clear_on_submit = true,
    focused         = input_focused,
    placeholder     = prompt_placeholder,
    on_change       = "input.changed",
    on_submit       = "input.submit",
    border_style    = input_border_style,
    border_key      = "input-field",
    min_lines       = 1,
    max_lines       = 6,
    selectable      = true,
    completions_view = {
      cursor_style = CURSOR_ROW_STYLE,
      empty_style  = STYLE.status_dim,
    },
  })

  -- An empty line above and below the chat. The sidebar has none, so its edge
  -- runs the full height of the window.
  local function blank_row()
    return tui.constrained {
      max_height = 1,
      child = tui.fill { char = " " },
    }
  end

  local left_column = tui.column {
    gap = 0,
    children = compact {
      blank_row(),
      tui.expanded { child = transcript(state, statusline, failed) },
      queued_message(state),
      waiting and tui.text { content = waiting, style = STYLE.system, wrap = "word" } or nil,
      input_field,
      state.rewind_notice and tui.text {
        content = state.rewind_notice,
        style = STYLE.popup_user,
        wrap = "word",
      } or nil,
      statusline.view(state),
      blank_row(),
    },
  }

  local main_row = tui.row {
    gap = 0,
    children = compact {
      tui.expanded { child = left_column },
      state.show_sidebar and run_panel.vertical_separator() or nil,
      state.show_sidebar and run_panel.panel(state)         or nil,
    },
  }

  return tui.stack {
    children = compact {
      main_row,
      popups.view(state, function() return controller.key_help() .. "\n\n" .. slash.help() end),
      toast_widget.view({ toasts = state.toasts, now_ms = clock.now_ms() }),
    },
  }
end

function M.build(deps)
  -- `opening`: the session is not open yet, so only say what it waits for.
  return function(state, failed, opening)
    return render(state, deps.statusline, deps.slash, failed, opening)
  end
end

return M
