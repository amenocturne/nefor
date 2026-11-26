-- Shared styles, layout helpers and data paths for the chat surface.

local tui_lib = require("nefor-tui")
local util    = tui_lib.util

local M = {}

M.shallow_merge   = util.shallow_merge
M.NIL_SENTINEL    = util.NIL
M.bordered_box    = util.bordered_box

-- Resolve the engine's data root from env vars. Must match
-- `nefor.fs.data_root()` exactly so readers and writers agree on the
-- on-disk location. Cascade, first hit wins:
--   1. NEFOR_DATA_DIR — canonical setting (engine always propagates
--      its resolved value into this env var when spawning plugins).
--   2. XDG_DATA_HOME/nefor — standard XDG.
--   3. $HOME/.local/share/nefor — XDG default fallback.
-- Returns nil only when NEFOR_DATA_DIR and XDG_DATA_HOME and HOME are
-- all unset (no sane default available).
--
-- The chat surface runs inside the nefor-tui plugin's Lua VM where the
-- engine `nefor.fs.*` bindings aren't installed; this resolver is a
-- matching reimplementation rather than a delegation. Centralised here
-- so the session picker and the input-history file stay in sync.
function M.data_root()
  local override = os.getenv("NEFOR_DATA_DIR")
  if override ~= nil and override ~= "" then return override end
  local xdg = os.getenv("XDG_DATA_HOME")
  if xdg ~= nil and xdg ~= "" then return xdg .. "/nefor" end
  local home = os.getenv("HOME") or ""
  if home == "" then return nil end
  return home .. "/.local/share/nefor"
end

function M.sessions_root()
  local override = os.getenv("NEFOR_SESSIONS_DIR")
  if override ~= nil and override ~= "" then return override end
  local root = M.data_root()
  if root == nil then return nil end
  return root .. "/sessions"
end

-- Drop nil holes from an array so reducer-built children lists stay
-- dense. Lua's table constructor with conditionally-nil entries leaves
-- gaps that break `ipairs`; the renderer relies on contiguous indices.
function M.compact(list)
  local out = {}
  if list == nil then return out end
  local maxn = 0
  for k, _ in pairs(list) do
    if type(k) == "number" and k > maxn then maxn = k end
  end
  for i = 1, maxn do
    local v = list[i]
    if v ~= nil then out[#out + 1] = v end
  end
  return out
end

M.C = {
  user            = "#7FB4FF",
  system          = "#808080",
  status_dim      = "#606060",
  status_warn     = "#D7AF5F",
  status_danger   = "#D75F5F",
  status_ok       = "#87D787",
  md_heading      = "#FFB86C",
  md_code_fg      = "#C0C0C0",
  -- Code-block bg: a clearly-grey rectangle that stays readable
  -- against `md_code_fg` on every terminal profile (~7:1 contrast).
  -- Darker values muddy out on warm-colour profiles.
  md_code_inline_bg = "#3a3a3a",
  md_code_block_bg  = "#3a3a3a",
  footer          = "#707070",
  graph_result    = "#5FD7D7",
}

local C = M.C

M.STYLE = {
  user_chrome     = { fg = C.user, bold = true },
  user_chrome_queued = { fg = C.status_dim, bold = false },
  -- Input-field border. Same blue as user blocks so the input reads as
  -- a peer to user message blocks rather than a separate widget kind.
  input_border          = { fg = C.user, bold = true },
  input_border_unfocused= { fg = C.status_dim },
  body_default    = nil,
  system          = { fg = C.system, italic = true },
  compaction_separator = { fg = C.user, bold = true },
  status          = { fg = C.system },
  status_dim      = { fg = C.status_dim },
  status_warn     = { fg = C.status_warn },
  status_danger   = { fg = C.status_danger, bold = true },
  status_ok       = { fg = C.status_ok },
  status_info     = { fg = C.user },
  status_bar_fill = { fg = C.user },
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
  toast           = { fg = C.user },
  panel_separator   = { fg = C.footer },
  panel_pending     = { fg = C.status_dim },
  panel_running     = { fg = C.status_warn },
  panel_done        = { fg = C.status_ok },
  panel_error       = { fg = C.status_danger, bold = true },
  panel_skipped     = { fg = C.status_dim, italic = true },
  -- Stale-activity alarm (running actor with no stream events past the
  -- staleness threshold). Same weight as panel_error — a possibly-stuck
  -- agent must be impossible to miss — but named separately because it
  -- marks suspicion, not a terminal state.
  panel_stale       = { fg = C.status_danger, bold = true },
}

M.MARKDOWN_THEME = {
  bold          = { bold = true },
  italic        = { italic = true },
  code          = { fg = C.md_code_fg, bg = C.md_code_inline_bg },
  code_block    = { fg = C.md_code_fg, bg = C.md_code_block_bg },
  -- Heading hierarchy: filled-to-hollow circle glyphs encode depth
  -- (Emacs org-bullets-style) and a rotating color palette gives each
  -- level a distinct hue. Bold for top three, italic decay for h4-h6
  -- so visual weight tracks importance even though terminals can't
  -- shrink fonts.
  h1 = { prefix = "●", fg = "#ff66cc", bold = true, underline = true },
  h2 = { prefix = "◉", fg = "#66ddff", bold = true },
  h3 = { prefix = "◎", fg = "#88aaff", bold = true },
  h4 = { prefix = "○", fg = "#88dd88", bold = true, italic = true },
  h5 = { prefix = "◌", fg = "#ddcc66", italic = true },
  h6 = { prefix = "·", fg = "#dd9966", italic = true },
  link          = { fg = C.user, underline = true },
  -- Blockquote: the `▎ ` rail glyph + dim cyan italic clearly reads
  -- as "this is a quote" without competing visually with regular prose.
  blockquote    = { fg = "#7faaaa", italic = true },
  list_marker   = { fg = C.user },
  strikethrough = { strikethrough = true },
}

M.CURSOR_ROW_STYLE = { fg = "#000000", bg = C.user }

function M.md(source)
  return tui.markdown { source = source or "", theme = M.MARKDOWN_THEME, wrap = "word" }
end

return M
