-- A list of entries that scrolls and stays at its end, such as a conversation.
local tui = require("libs.tui.primitives")

local M = {}

-- How entries looked when they were last drawn. A picture stays for the next screen and
-- goes away with its entry.
-- ast-grep-ignore: changing-file-variable
local pictures = setmetatable({}, { __mode = "k" })

local function entry_row(chat, entry, place)
  local look = chat.look(entry)
  local picture = pictures[entry]
  if picture and picture.place == place and picture.look == look then return picture.row end

  local row = tui.frozen(tui.column { key = "e" .. place, children = { chat.draw(entry, place) } })
  pictures[entry] = { place = place, look = look, row = row }
  return row
end

-- `chat` has:
--   key      for scrolling it
--   entries  tables that are never changed: another entry takes the place of one
--   draw     fn(entry, place): its widget. Called again only when its look or place changes
--   look     fn(entry): a name for the way it is shown now
--   last     a widget below the entries, if there is one
function M.view(chat)
  local rows = {}
  for place, entry in ipairs(chat.entries) do rows[place] = entry_row(chat, entry, place) end
  rows[#rows + 1] = tui.column { key = "_append", children = { chat.last } }

  return tui.scrollable {
    key = chat.key,
    stick_to = "end",
    selectable = true,
    child = tui.padding {
      value = { right = 1 },
      child = tui.column { gap = 1, children = rows },
    },
  }
end

return M
