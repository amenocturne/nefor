-- Colors, styles and small helpers the chat modules share.

local tui = require("libs.tui.primitives")
local util = require("libs.tui.util")

local M = {}

-- === Changing the state ===
--
-- Nothing in the state is changed in place, so the screen before a message and the one
-- after it can be compared. `with(state, { focus = "prompt", popup = NONE })` is a copy
-- with another focus and no popup.

M.NONE = util.NIL

function M.with(old, changes)
  local new = {}
  for name, value in pairs(old) do new[name] = value end
  for name, value in pairs(changes) do
    if value == M.NONE then new[name] = nil else new[name] = value end
  end
  return new
end

-- A copy of `list` with `item` at the end.
function M.appended(list, item)
  local new = { table.unpack(list) }
  new[#new + 1] = item
  return new
end

-- `{ a, b and c or nil, d }` has a gap when the middle one is nil, and `ipairs` stops
-- there. This closes such gaps in a list of widgets.
function M.compact(list)
  local last, out = 0, {}
  for index in pairs(list) do last = math.max(last, index) end
  for index = 1, last do out[#out + 1] = list[index] end
  return out
end

-- The keys of a table in order.
function M.sorted_keys(map)
  local keys = {}
  for key in pairs(map) do keys[#keys + 1] = key end
  table.sort(keys)
  return keys
end

-- === Effects ===

-- Puts a message on the bus. Every actor receives it.
function M.publish(body) return { kind = "publish", body = body } end

-- Gives the chat this message after a while.
function M.later(delay_ms, body) return { kind = "dispatch_after", delay_ms = delay_ms, body = body } end

-- For the terminal. `key` names a scrollable part of the screen; `y`, `start` and `finish`
-- are lines of it.
local function display(command) return { kind = "display", command = command } end

function M.scroll_to(key, y) return display { kind = "scroll_to", key = key, y = y } end
function M.scroll_by(key, delta) return display { kind = "scroll_by", key = key, delta = delta } end
function M.scroll_to_end(key) return display { kind = "scroll_into_view", key = key } end

function M.scroll_reveal(key, start, finish)
  return display { kind = "scroll_reveal", key = key, start = start, finish = finish }
end

function M.copy(text) return display { kind = "copy", text = text } end

-- === Colors and styles ===

M.C = {
  user            = "#7FB4FF",
  system          = "#808080",
  status_dim      = "#606060",
  status_warn     = "#D7AF5F",
  status_danger   = "#D75F5F",
  status_ok       = "#87D787",
  md_heading      = "#FFB86C",
  -- Light enough to be seen as a rectangle on warm terminal profiles too.
  code            = "#C0C0C0",
  code_background = "#3a3a3a",
  footer          = "#707070",
  graph_result    = "#5FD7D7",
}

local C = M.C

M.STYLE = {
  user               = { fg = C.user, bold = true },
  -- A prompt that waits for the lead.
  user_queued        = { fg = C.status_dim },
  -- The same blue as a sent prompt: the input is the next one.
  input_border       = { fg = C.user, bold = true },
  input_border_unfocused = { fg = C.status_dim },
  cursor_row         = { fg = "#000000", bg = C.user },
  system             = { fg = C.system, italic = true },
  reasoning          = { fg = C.system, italic = true },
  code               = { fg = C.code, bg = C.code_background },
  status             = { fg = C.system },
  status_dim         = { fg = C.status_dim },
  status_warn        = { fg = C.status_warn },
  status_danger      = { fg = C.status_danger, bold = true },
  status_ok          = { fg = C.status_ok },
  footer             = { fg = C.footer },
  tool_name          = { fg = C.md_heading, bold = true },
  graph_result       = { fg = C.graph_result, bold = true },
  popup              = { fg = C.user, bold = true },
  popup_warn         = { fg = C.status_warn, bold = true },
}

M.MARKDOWN_THEME = {
  bold          = { bold = true },
  italic        = { italic = true },
  code          = M.STYLE.code,
  code_block    = M.STYLE.code,
  -- A terminal has one font size, so a heading's level shows in its bullet,
  -- its color and its weight.
  h1 = { prefix = "●", fg = "#ff66cc", bold = true, underline = true },
  h2 = { prefix = "◉", fg = "#66ddff", bold = true },
  h3 = { prefix = "◎", fg = "#88aaff", bold = true },
  h4 = { prefix = "○", fg = "#88dd88", bold = true, italic = true },
  h5 = { prefix = "◌", fg = "#ddcc66", italic = true },
  h6 = { prefix = "·", fg = "#dd9966", italic = true },
  link          = { fg = C.user, underline = true },
  blockquote    = { fg = "#7faaaa", italic = true },
  list_marker   = { fg = C.user },
  strikethrough = { strikethrough = true },
}

-- === Widgets ===

-- One line, cut at the edge, unless `wrap` says otherwise.
function M.text(content, style, wrap)
  return tui.text { content = content, style = style, wrap = wrap or "none" }
end

function M.markdown(source)
  return tui.markdown { source = source, theme = M.MARKDOWN_THEME }
end

M.bordered_box = util.bordered_box

return M
