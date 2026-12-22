package.path = "lua/?.lua;lua/?/init.lua;" .. package.path

if not nefor then
  local array_mt = {}
  nefor = { json = {
    mark_array = function(items) return setmetatable(items, array_mt) end,
    is_array = function(items) return getmetatable(items) == array_mt end,
  } }
end

local primitives = require("libs.tui.primitives")
tui = primitives
local encode = primitives.encode

local source = tui.anchored {
  anchor = "bottom-right", width = "80%", height = 10,
  child = tui.padding { value = { top = 2 }, child = tui.column { children = {
    tui.text { content = "text", style = { fg = "#0135ff", bg = "reset" } },
    tui.spans { spans = { { text = "span", fg = 0, bold = true } }, wrap = "tail-ellipsis" },
    tui.markdown { source = "# title", theme = { h1 = { prefix = "● tail", fg = { g = 35 } } } },
    tui.animation { frames = { "a", { { text = "b" } } }, duration_ms = 80 },
    tui.text_input { key = "prompt", min_lines = 2, on_change = "edit" },
    tui.align { child = tui.expanded { child = tui.constrained { child = tui.fill { char = " " } } } },
    tui.row { children = { tui.stack {}, tui.spacer {}, tui.spans { spans = {} } } },
  } } },
}
local wire = encode(source)
if nefor.json.encode then
  local line = nefor.json.encode { kind = "view", root = wire }
  wire = nefor.json.decode(line).root
end
assert(source._tui_kind == "anchored" and wire._tui_kind == nil)
assert(wire.kind == "anchored" and wire.anchor == "bottom_right" and wire.offset_y == 0)
assert(wire.width.percent == 80 and wire.height.cells == 10)
assert(wire.child.top == 2 and wire.child.right == 0)
local column = wire.child.child
assert(column.gap == 0 and column.selectable == false)
local text, spans, md, anim, input, align, row = table.unpack(column.children)
assert(text.wrap == "word" and text.style.fg.rgb[3] == 255 and text.style.bg == "reset")
assert(text.style.bold == false and text.style.strikethrough == false)
assert(spans.wrap == "tail_ellipsis" and spans.spans[1].style.fg.indexed == 0 and spans.spans[1].style.bold)
assert(md.theme.h1.prefix == "●" and md.theme.h1.style.fg.rgb[2] == 35)
assert(anim.direction == "forward" and anim.frames[1].text == "a" and anim.frames[2].spans[1].text == "b")
assert(input.min_lines == 2 and input.max_lines == 2 and input.focused == false and input.on_change == "edit")
assert(align.alignment == "center" and align.child.fit == "tight" and align.child.flex == 1)
assert(align.child.child.child.char == " ")
assert(nefor.json.is_array(row.children[1].children) and #row.children[1].children == 0)
assert(row.children[2].flex == 1)
assert(nefor.json.is_array(row.children[3].spans) and #row.children[3].spans == 0)

local W = require("libs.tui").widget
local total, calls = 240, 0
local entries = {}
for i = 1, total do entries[i] = "message " .. i end
local transcript = encode(W.chat.view {
  entries = function() return entries end,
  key = "transcript",
  render_entry = function(entry, index)
    calls = calls + 1
    return tui.markdown { source = entry, key = "message-" .. index }
  end,
  append = tui.text { content = "working…" },
})
assert(calls == total and transcript.virtual_content_height == nil)
assert(transcript.kind == "scrollable" and transcript.stick_to == "end")
assert(transcript.scrollbar == "auto" and transcript.selectable == true)
local children = transcript.child.child.children
assert(#children == total + 1)
assert(children[1].children[1].source == entries[1])
assert(children[total].children[1].key == "message-" .. total)
assert(children[total + 1].children[1].content == "working…")

local frozen = tui.frozen(tui.text { content = "settled" })
local first = encode(tui.column { children = { frozen } }).children[1]
assert(first.kind == "text" and first.content == "settled")
assert(encode(tui.column { children = { frozen } }).children[1] == first, "a frozen part is encoded once")

local drawn, look = {}, "collapsed"
local list = { { text = "one" }, { text = "two" } }
local function draw()
  return encode(W.chat.view {
    entries = function() return list end,
    entry_look = function() return look end,
    render_entry = function(entry)
      drawn[#drawn + 1] = entry.text
      return tui.text { content = entry.text .. " " .. look }
    end,
  }).child.child.children
end
local before = draw()
list = { list[1], { text = "two more" } }
local after = draw()
assert(table.concat(drawn, ",") == "one,two,two more", "only the new entry is drawn")
assert(after[1] == before[1] and after[2].children[1].content == "two more collapsed")
look = "expanded"
assert(draw()[1].children[1].content == "one expanded")

print("TUI primitive encoding and full transcript: ok")
