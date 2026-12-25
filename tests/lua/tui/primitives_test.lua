package.path = "lua/?.lua;lua/?/init.lua;" .. package.path

if not nefor then
  local array_mt = {}
  nefor = { json = {
    mark_array = function(items) return setmetatable(items, array_mt) end,
    is_array = function(items) return getmetatable(items) == array_mt end,
  } }
end

local tui = require("libs.tui.primitives")

local column = tui.column { key = "k", children = { nil, tui.stack { children = {} }, nil, tui.text { content = "last" } } }
assert(column.kind == "column" and column.key == "k")
assert(#column.children == 2 and column.children[2].content == "last", "a gap takes no place")
assert(nefor.json.is_array(column.children[1].children), "no children are an empty list, not an empty object")
local spans = tui.spans { spans = { { text = "one" }, nil, { text = "three", bold = true } } }
assert(#spans.spans == 2 and spans.spans[2].bold)

local popup = require("libs.tui.widget.popup").view {
  title = "Title", scroll_key = "body", width = 50, height = 50, children = { tui.text { content = "text" } },
}
local frame = popup.child.children[2]
assert(frame.children[2].children[2].child.content == "Title")
assert(frame.key and frame.selectable, "a drag on the title selects it, and not what is behind the popup")

local chat = require("libs.tui.widget.chat")
local total, calls = 240, 0
local entries = {}
for i = 1, total do entries[i] = { text = "message " .. i } end
local transcript = chat.view {
  entries = entries,
  key = "transcript",
  look = function() return "plain" end,
  draw = function(entry, place)
    calls = calls + 1
    return tui.markdown { source = entry.text, key = "message-" .. place }
  end,
  last = tui.text { content = "working…" },
}
assert(calls == total and transcript.kind == "scrollable" and transcript.stick_to_end)
local children = transcript.child.child.children
assert(#children == total + 1)
assert(children[1].children[1].source == entries[1].text)
assert(children[total].children[1].key == "message-" .. total)
assert(children[total + 1].children[1].content == "working…")

local drawn, look = {}, "collapsed"
local list = { { text = "one" }, { text = "two" } }
local function draw()
  return chat.view {
    key = "transcript",
    entries = list,
    look = function() return look end,
    draw = function(entry)
      drawn[#drawn + 1] = entry.text
      return tui.text { content = entry.text .. " " .. look }
    end,
  }.child.child.children
end
local before = draw()
list = { list[1], { text = "two more" } }
local after = draw()
assert(table.concat(drawn, ",") == "one,two,two more", "only the new entry is drawn")
assert(after[1] == before[1] and after[2].children[1].content == "two more collapsed")
look = "expanded"
assert(draw()[1].children[1].content == "one expanded")

print("TUI primitives and full transcript: ok")
