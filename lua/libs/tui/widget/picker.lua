-- A list to choose one row from, with the arrow keys. The caller keeps the cursor and, if
-- the list can be filtered, what was typed.
local tui = require("libs.tui.primitives")

local M = {}

-- `cursor`, or the nearest row there is. An empty list has it on row 1.
function M.clamp(cursor, count)
  return math.max(1, math.min(cursor, count))
end

-- The first and the last of the rows to show, with the cursor among them.
function M.window(cursor, count, height)
  local first = math.max(1, math.min(cursor - height + 1, count - height + 1))
  return first, math.min(first + height - 1, count)
end

-- The cursor after an arrow key; at the ends it goes on from the other side. Nothing for
-- other keys.
function M.moved(kind, cursor, count)
  if kind ~= "key.up" and kind ~= "key.down" then return nil end
  if count == 0 then return cursor end
  local moved = M.clamp(cursor, count) + (kind == "key.up" and -1 or 1)
  if moved < 1 then return count end
  if moved > count then return 1 end
  return moved
end

-- The filter after a key that types or deletes a character. Nothing for other keys.
function M.typed(kind, query)
  if kind == "key.backspace" then return query:sub(1, -2) end
  if kind == "key.space" then return query .. " " end
  local letter = kind:match("^key%.([!-~])$")
  return letter and query .. letter
end

-- `list` has:
--   rows, cursor
--   height       how many rows to show
--   line         fn(row): its text
--   row_style, cursor_style
--   empty        what to say when there are no rows
function M.view(list)
  local count = #list.rows
  if count == 0 then return list.empty end

  local cursor = M.clamp(list.cursor, count)
  local first, last = M.window(cursor, count, list.height)
  local lines = {}
  for i = first, last do
    lines[#lines + 1] = tui.text {
      content = list.line(list.rows[i]),
      style = i == cursor and list.cursor_style or list.row_style,
      wrap = "ellipsis",
    }
  end
  return tui.column { children = lines }
end

return M
