-- Colors, styles and small helpers the chat modules share.

local tui = require("libs.tui.primitives")
local tui_lib = require("libs.tui")
local util    = tui_lib.util

local M = {}

M.shallow_merge   = util.shallow_merge
M.NIL_SENTINEL    = util.NIL
M.bordered_box    = util.bordered_box

-- `{ a, b and c or nil, d }` has a gap when the middle one is nil, and `ipairs`
-- stops there. This closes such gaps in a list of widgets.
function M.compact(list)
  local last, out = 0, {}
  for index in pairs(list) do last = math.max(last, index) end
  for index = 1, last do out[#out + 1] = list[index] end
  return out
end

-- An effect that puts a message on the bus. Every actor receives it.
function M.publish(body) return { kind = "publish", body = body } end

-- Effects for the terminal. `key` names a scrollable part of the screen; `y`,
-- `start` and `finish` are lines of it.
local function display(command) return { kind = "display", command = command } end
function M.scroll_to(key, y) return display { kind = "scroll_to", key = key, y = y } end
function M.scroll_by(key, delta) return display { kind = "scroll_by", key = key, delta = delta } end
function M.scroll_to_end(key) return display { kind = "scroll_into_view", key = key } end
function M.scroll_reveal(key, start, finish)
  return display { kind = "scroll_reveal", key = key, start = start, finish = finish }
end
function M.copy(text) return display { kind = "copy", text = text } end

M.C = {
  user            = "#7FB4FF",
  system          = "#808080",
  status_dim      = "#606060",
  status_warn     = "#D7AF5F",
  status_danger   = "#D75F5F",
  status_ok       = "#87D787",
  md_heading      = "#FFB86C",
  md_code_fg      = "#C0C0C0",
  -- Light enough to be seen as a rectangle on warm terminal profiles too.
  md_code_inline_bg = "#3a3a3a",
  md_code_block_bg  = "#3a3a3a",
  footer          = "#707070",
  graph_result    = "#5FD7D7",
}

local C = M.C

M.STYLE = {
  user_chrome     = { fg = C.user, bold = true },
  user_chrome_queued = { fg = C.status_dim, bold = false },
  -- The same blue as a sent prompt: the input is the next one.
  input_border          = { fg = C.user, bold = true },
  input_border_unfocused= { fg = C.status_dim },
  system          = { fg = C.system, italic = true },
  compaction_separator = { fg = C.user, bold = true },
  status          = { fg = C.system },
  status_dim      = { fg = C.status_dim },
  status_warn     = { fg = C.status_warn },
  status_danger   = { fg = C.status_danger, bold = true },
  status_ok       = { fg = C.status_ok },
  footer          = { fg = C.footer },
  reasoning       = { fg = C.system, italic = true },
  tool_name       = { fg = C.md_heading, bold = true },
  tool_error      = { fg = C.status_danger, bold = true },
  graph_result_name   = { fg = C.graph_result, bold = true },
  graph_result_error  = { fg = C.status_danger, bold = true },
  popup_user      = { fg = C.user, bold = true },
  popup_warn      = { fg = C.status_warn, bold = true },
  popup_danger    = { fg = C.status_danger, bold = true },
  popup_info      = { fg = C.user, bold = true },
  panel_separator   = { fg = C.footer },
  panel_pending     = { fg = C.status_dim },
  panel_running     = { fg = C.status_warn },
  panel_done        = { fg = C.status_ok },
  panel_error       = { fg = C.status_danger, bold = true },
  -- An agent that has been silent for long. As loud as an error, though it may
  -- still be working.
  panel_stale       = { fg = C.status_danger, bold = true },
}

M.MARKDOWN_THEME = {
  bold          = { bold = true },
  italic        = { italic = true },
  code          = { fg = C.md_code_fg, bg = C.md_code_inline_bg },
  code_block    = { fg = C.md_code_fg, bg = C.md_code_block_bg },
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

M.CURSOR_ROW_STYLE = { fg = "#000000", bg = C.user }

function M.md(source)
  return tui.markdown { source = source or "", theme = M.MARKDOWN_THEME, wrap = "word" }
end

return M
