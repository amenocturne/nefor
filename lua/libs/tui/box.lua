-- A border around something.
local tui = require("libs.tui.primitives")

local M = {}

local function rule(left, right, style)
  return tui.constrained {
    max_height = 1,
    child = tui.row {
      children = {
        tui.text { content = left, style = style, wrap = "none" },
        tui.expanded { child = tui.fill { char = "─", style = style } },
        tui.text { content = right, style = style, wrap = "none" },
      },
    },
  }
end

-- The first and the last row of a box.
function M.top(style) return rule("╭", "╮", style) end
function M.bottom(style) return rule("╰", "╯", style) end

-- What is between them: `child` with a border on both sides.
function M.sides(child, style)
  local side = tui.constrained { max_width = 1, child = tui.fill { char = "│", style = style } }
  return tui.row { children = { side, tui.expanded { child = child }, side } }
end

-- As high as `child`. With a `key` the box stays the same one when other rows appear
-- above it.
function M.around(child, style, key)
  return tui.column {
    key = key,
    children = { M.top(style), M.sides(child, style), M.bottom(style) },
  }
end

return M
