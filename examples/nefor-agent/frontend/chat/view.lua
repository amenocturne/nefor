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
local box = require("libs.tui.box")
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local chat_format = require("frontend.chat.chat_format")
local entries = require("frontend.chat.entries")
local model_selection = require("frontend.chat.model_selection")
local popups = require("frontend.chat.popups")
local prompt = require("frontend.chat.prompt")
local queued_input = require("frontend.chat.queued_input")
local quit = require("frontend.chat.quit")
local run_panel = require("frontend.chat.run_panel")
local is_streaming = require("frontend.chat.transcript").is_streaming
local STYLE = common.STYLE
local text = common.text

local M = {}

-- === The transcript ===

-- Each line is centered.
local function welcome_banner(lines)
  local rows = {}
  for i, line in ipairs(lines) do
    -- An align takes all the height it can get. Without the limit the first line would leave
    -- none for the others.
    rows[i] = tui.constrained { max_height = 1, child = tui.anchored { child = text(line, STYLE.status_dim) } }
  end
  return tui.anchored { child = tui.column { children = rows } }
end

local function thinking(state)
  local elapsed_ms = state.waiting_since and clock.now_ms() - state.waiting_since or 0
  if elapsed_ms < 1000 then return text("[thinking...]", STYLE.system) end
  return text("[thinking... " .. chat_format.humanize_duration_ms(elapsed_ms) .. "]", STYLE.system)
end

local function visible_entries(state)
  local visible = {}
  for _, entry in state.entries:each() do
    if not entries.is_hidden(state, entry) and entry.unread ~= "queued" then visible[#visible + 1] = entry end
  end
  return visible
end

-- `failed` hears why an entry could not be drawn, and a line says so in its place.
local function draw_entry(state, entry, place, failed)
  local drawn, result = pcall(entries.render, state, entry, place)
  if drawn then return result end
  result = tostring(result)
  failed(result)
  return text("couldn't draw this entry: " .. result:match("^[^\n]*"), STYLE.status_danger, "word")
end

local function transcript(state, banner, failed)
  local shown = visible_entries(state)
  local answering = is_streaming(state)
  local list = chat_widget.view {
    key = "transcript",
    entries = shown,
    draw = function(entry, place) return draw_entry(state, entry, place, failed) end,
    look = function(entry)
      local look = state.expanded_details and "expanded" or "collapsed"
      if entry.kind ~= "tool_call" then return look end
      if entry.id == state.raw_tool_id then look = look .. " raw" end
      -- Another description of the tool is another table, with another address.
      return look .. " " .. tostring(state.tool_displays[entry.name])
    end,
    last = state.awaiting_answer and not answering and thinking(state) or nil,
  }
  local fresh = #shown == 0 and not answering and not state.awaiting_answer
  if not fresh or #banner == 0 then return list end
  return tui.stack { children = { list, welcome_banner(banner) } }
end

-- What the person sent and the lead hasn't taken yet.
local function queued_message(state)
  local entry = queued_input.queued(state)
  return entry and tui.column { key = "queued-message", children = { entries.render(state, entry) } } or nil
end

-- What the user chose while the lead works. The turn goes on without it.
local function waiting_changes(state)
  local commands = model_selection.pending(state)
  if state.pending.compaction then commands[#commands + 1] = "/compact" end
  if #commands == 0 or not (state.active_turn_id or state.awaiting_answer) then return nil end
  return box.around(text("After this turn: " .. table.concat(commands, ", "), nil, "word"), STYLE.user_queued)
end

-- === The input ===

local function input(state, pasted_images)
  local focused = prompt.has_focus(state)
  local highlighted = focused or state.rewind_notice ~= nil
  return prompt_widget.view {
    key = "input",
    focused = focused,
    pasted_images = pasted_images,
    -- An empty grey input looks broken, so it says how to get back to it.
    placeholder = state.focus == "sidebar" and "— Tab to return" or nil,
    style = highlighted and STYLE.input_border or STYLE.input_border_unfocused,
    completion = not state.opening and state.completion or nil,
    cursor_style = STYLE.cursor_row,
    empty_style = STYLE.status_dim,
  }
end

-- === The screen ===

-- An empty line above and below the chat. The sidebar has none, so its edge runs the full
-- height of the window.
local BLANK_ROW = tui.constrained { max_height = 1, child = tui.fill { char = " " } }

local function waiting_text(state)
  return "[waiting for " .. state.waiting_for .. " to start…]"
end

-- Instead of everything else but the last rows, until the session is open. The input has the same
-- place in the view as later, so that for the terminal it is the same one.
local function loading(state, options)
  local progress = state.waiting_for and waiting_text(state) or state.opening and "[loading session…]" or ""
  local warning = quit.warning_text(state, clock.now_ms())
  local line = text(warning and progress .. "  " .. warning or progress, STYLE.system)
  return tui.stack { children = { tui.row { children = { tui.expanded { child = tui.column { children = {
    tui.expanded { child = line },
    input(state, options.pasted_images),
    options.statusline(state),
    BLANK_ROW,
  } } } } } } }
end

local function chat_column(state, options, failed)
  return tui.column {
    children = {
      BLANK_ROW,
      tui.expanded { child = transcript(state, options.banner, failed) },
      waiting_changes(state),
      queued_message(state),
      state.waiting_for and text(waiting_text(state), STYLE.system, "word"),
      input(state, options.pasted_images),
      state.rewind_notice and text(state.rewind_notice, STYLE.popup, "word"),
      options.statusline(state),
      BLANK_ROW,
    },
  }
end

-- `options` has the `banner` of an empty chat, as a list of lines, the `statusline` of a
-- state, `help`, which returns the text of the help popup, and `pasted_images`, the folder for
-- images that are pasted. `opening` is set while a new session isn't open yet.
function M.build(options)
  return function(state, failed, opening)
    -- After /new the terminal still has the screen before.
    if opening and state.opening and not state.waiting_for then return nil end
    if opening or state.opening and state.opening.operation == "resume" then return loading(state, options) end

    local columns = { tui.expanded { child = chat_column(state, options, failed) } }
    if state.show_sidebar then
      columns[2] = run_panel.edge()
      columns[3] = run_panel.view(state)
    end
    return tui.stack {
      children = {
        tui.row { children = columns },
        popups.view(state, options.help),
        toast_widget.view(state.toasts, clock.now_ms()),
      },
    }
  end
end

return M
