-- A notice in the upper right corner that slides in, stays for a while and slides out. There it
-- hides neither what is typed nor what is new:
--
--   { text, level = "info", "warn" or "error", started_at_ms, ttl_ms }
--
-- The caller forgets the ones whose time is over (`is_expired`).
local cells = require("libs.tui.cells")
local tui = require("libs.tui.primitives")

local M = {}

local LOOK = {
  info = { text = { fg = "#88ccff" }, border = { fg = "#7faaaa" } },
  warn = { text = { fg = "#D7AF5F" }, border = { fg = "#D7AF5F" } },
  error = { text = { fg = "#D75F5F" }, border = { fg = "#D75F5F" } },
}

local SLIDE_MS = 220
local HEIGHT = 3
-- The lines go on past the edge of the screen instead of ending at it.
local BEYOND_EDGE = 6

function M.is_expired(toast, now_ms)
  return now_ms >= toast.started_at_ms + toast.ttl_ms
end

-- How much of the toast is on the screen, from 0 to 1: fast at the edge, slow at rest.
local function visible_part(toast, now_ms)
  local shown_for = now_ms - toast.started_at_ms
  local left = toast.ttl_ms - shown_for
  if shown_for < SLIDE_MS then return 1 - (1 - shown_for / SLIDE_MS) ^ 3 end
  if left < SLIDE_MS then return 1 - (1 - left / SLIDE_MS) ^ 3 end
  return 1
end

local function row(content, style)
  return tui.constrained {
    max_height = 1,
    child = tui.text { content = content, style = style, wrap = "none" },
  }
end

-- The first of `toasts` whose time isn't over, or nothing.
function M.view(toasts, now_ms)
  local toast
  for _, each in ipairs(toasts) do
    if not M.is_expired(each, now_ms) then toast = each; break end
  end
  if not toast then return nil end

  local width = 2 + cells.width(toast.text) + BEYOND_EDGE
  -- The toast is held at the right edge, so it slides in as it gets wider.
  local visible = math.floor(width * visible_part(toast, now_ms) + 0.5)
  if visible <= 0 then return nil end

  local look = LOOK[toast.level] or LOOK.info
  local line = ("─"):rep(width - 1)
  return tui.anchored {
    anchor = "top_right",
    width = { cells = visible },
    height = { cells = HEIGHT },
    child = tui.column {
      key = "toast-box",
      children = {
        row("╭" .. line, look.border),
        row("│ " .. toast.text .. (" "):rep(BEYOND_EDGE), look.text),
        row("╰" .. line, look.border),
      },
    },
  }
end

return M
