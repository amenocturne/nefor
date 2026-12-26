-- A box over the middle of the screen, with a title and a body that scrolls:
--
--   title, style    the first row, and the style of it and of the border
--   header, footer  widgets that stay in place above and below the body
--   children, gap   the body: widgets below each other, a row apart unless `gap` says
--                   otherwise
--   width, height   in percent of the screen, with optional min_width and min_height in cells
--   scroll_key      the name of the body, for scrolling it
local tui = require("libs.tui.primitives")
local box = require("libs.tui.box")

local M = {}

local function header(popup)
  local title = tui.text { content = popup.title, style = popup.style, wrap = "none" }
  if not popup.header then return title end
  return tui.column { gap = 1, children = { title, popup.header } }
end

-- What is behind the popup must not show through its empty rows, or be selected with the
-- mouse. So every row is painted, and the frame is selectable like the body.
local function body(popup)
  local content = tui.scrollable {
    key = popup.scroll_key,
    child = tui.padding {
      top = 1, right = 1, bottom = 1, left = 1,
      child = tui.column { gap = popup.gap or 1, children = popup.children },
    },
  }
  return tui.stack { children = { tui.fill { char = " " }, content } }
end

function M.view(popup)
  local rows = { box.top(popup.style) }
  local function add(row) rows[#rows + 1] = row end
  add(box.sides(header(popup), popup.style))
  add(tui.expanded { child = box.sides(body(popup), popup.style) })
  if popup.footer then add(box.sides(popup.footer, popup.style)) end
  add(box.bottom(popup.style))

  local frame = tui.column { key = popup.scroll_key .. "_surface", selectable = true, children = rows }
  return tui.anchored {
    width = { percent = popup.width },
    height = { percent = popup.height },
    min_width = popup.min_width, min_height = popup.min_height,
    child = tui.stack { children = { tui.fill { char = " " }, frame } },
  }
end

return M
