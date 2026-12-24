-- The widgets the terminal knows, as functions:
--
--   tui.column { children = { tui.text { content = "Hello" }, tui.fill { char = "─" } } }
--
-- What each can have is in plugins/nefor-tui/src/desc.rs. A tree of them stays a Lua table
-- until `encode` turns it into what the terminal reads. A color is "#rrggbb", "reset", or
-- the number of one of the terminal's own.
local M = {}

-- Every widget, with the fields that always have a value.
local DEFAULTS = {
  text = { wrap = "word" },
  spans = { wrap = "word" },
  markdown = { wrap = "word" },
  animation = { direction = "forward" },
  column = { gap = 0, selectable = false },
  row = { gap = 0 },
  stack = {},
  padding = {},
  expanded = { flex = 1, fit = "tight" },
  spacer = { flex = 1 },
  fill = {},
  constrained = {},
  align = { alignment = "center" },
  anchored = { anchor = "center", offset_x = 0, offset_y = 0 },
  scrollable = { scrollbar = "auto", selectable = false },
  text_input = { value = "", clear_on_submit = false, focused = false, min_lines = 1, selectable = false },
}

local HAS_CHILD = {
  padding = true, expanded = true, constrained = true, align = true, anchored = true, scrollable = true,
}

for kind in pairs(DEFAULTS) do
  M[kind] = function(widget)
    widget._tui_kind = kind
    return widget
  end
end

-- === Values ===

local function default(value, fallback)
  if value == nil then return fallback end
  return value
end

-- A list may have gaps: `{ a, b and c or nil }`.
local function array(items, convert)
  local last, result = 0, {}
  for index in pairs(items) do last = math.max(last, index) end
  for index = 1, last do
    if items[index] ~= nil then result[#result + 1] = convert(items[index]) end
  end
  return nefor.json.mark_array(result)
end

local function color(value)
  if value == nil or value == "reset" then return value end
  if type(value) == "number" then return { indexed = value } end
  local r, g, b = value:match("^#(%x%x)(%x%x)(%x%x)$")
  assert(r, "expected a #rrggbb color")
  return { rgb = { tonumber(r, 16), tonumber(g, 16), tonumber(b, 16) } }
end

local function style(value)
  return {
    fg = color(value.fg),
    bg = color(value.bg),
    bold = default(value.bold, false),
    italic = default(value.italic, false),
    underline = default(value.underline, false),
    reverse = default(value.reverse, false),
    strikethrough = default(value.strikethrough, false),
  }
end

local function colors(values, names)
  if values == nil then return nil end
  local result = {}
  for _, name in ipairs(names) do result[name] = color(values[name]) end
  return result
end

local function spans(items)
  return array(items, function(span) return { text = span.text, style = style(span) } end)
end

local THEME_STYLES = {
  "bold", "italic", "code", "code_block", "link", "blockquote", "list_marker", "strikethrough",
}
local HEADINGS = { "h1", "h2", "h3", "h4", "h5", "h6" }

local function first_letter(text)
  return text and text:match("^" .. utf8.charpattern)
end

local function theme(values)
  if values == nil then return nil end
  local result = {}
  for _, name in ipairs(THEME_STYLES) do
    if values[name] then result[name] = style(values[name]) end
  end
  for _, name in ipairs(HEADINGS) do
    local heading = values[name]
    if heading then result[name] = { style = style(heading), prefix = first_letter(heading.prefix) } end
  end
  return result
end

-- A number of cells or a part of the screen such as "60%". Without one the widget is as
-- large as what is in it.
local function dimension(value)
  if value == nil then return "intrinsic" end
  if type(value) == "number" then return { cells = math.floor(value) } end
  local percent = tonumber(value:match("^%s*(%d+)%s*%%%s*$"))
  assert(percent and percent <= 100, "expected a dimension between 0% and 100%")
  return { percent = percent }
end

-- "tail-ellipsis" is `tail_ellipsis` for the terminal.
local function name_of(value)
  return (value:gsub("-", "_"))
end

-- === Widgets ===

-- What a kind of widget has besides its defaults and its child.
local fill_in = {}
local encode

function fill_in.text(widget, node)
  node.wrap = name_of(node.wrap)
  node.content = widget.content
  node.style = widget.style and style(widget.style)
end

function fill_in.spans(widget, node)
  node.wrap = name_of(node.wrap)
  node.spans = spans(widget.spans)
end

function fill_in.markdown(widget, node)
  node.wrap = name_of(node.wrap)
  node.source = widget.source
  node.theme = theme(widget.theme)
end

function fill_in.fill(widget, node)
  assert(type(widget.char) == "string" and widget.char ~= "", "tui.fill requires a nonempty char")
  node.char = widget.char
  node.style = widget.style and style(widget.style)
end

local function animation_frame(frame)
  if type(frame) == "string" then return { text = frame } end
  assert(#frame > 0, "tui.animation span frame must not be empty")
  return { spans = spans(frame) }
end

function fill_in.animation(widget, node)
  assert(#widget.frames > 0, "tui.animation requires at least one frame")
  assert(widget.duration_ms >= 1, "tui.animation requires a positive duration_ms")
  assert(widget.iterations == nil or widget.iterations > 0, "tui.animation requires positive iterations or nil")
  node.frames = array(widget.frames, animation_frame)
  node.duration_ms = math.floor(widget.duration_ms)
  node.iterations = widget.iterations
end

local function several(widget, node)
  node.children = array(widget.children or {}, encode)
end
fill_in.column, fill_in.row, fill_in.stack = several, several, several

-- `value` is for every side, or a table with some of them.
function fill_in.padding(widget, node)
  local value = default(widget.value, 0)
  for _, side in ipairs { "top", "right", "bottom", "left" } do
    node[side] = type(value) == "table" and (value[side] or 0) or value
  end
end

function fill_in.constrained(widget, node)
  for _, limit in ipairs { "min_width", "max_width", "min_height", "max_height" } do
    node[limit] = widget[limit]
  end
end

function fill_in.align(_, node)
  node.alignment = name_of(node.alignment)
end

function fill_in.anchored(widget, node)
  node.anchor = name_of(node.anchor)
  node.width = dimension(widget.width)
  node.height = dimension(widget.height)
end

function fill_in.scrollable(widget, node)
  assert(node.key, "tui.scrollable requires a key")
  node.stick_to = widget.stick_to
  node.on_scroll = widget.on_scroll
  node.style = colors(widget.style, { "scrollbar_fg", "scrollbar_bg", "thumb" })
end

function fill_in.text_input(widget, node)
  assert(node.key, "tui.text_input requires a key")
  node.max_lines = default(widget.max_lines, node.min_lines)
  assert(node.min_lines >= 1 and node.max_lines >= node.min_lines, "invalid tui.text_input line bounds")
  node.on_change = widget.on_change
  node.on_submit = widget.on_submit
  node.placeholder = widget.placeholder
  node.style = colors(widget.style, { "fg", "bg", "cursor", "selection_bg", "placeholder" })
end

encode = function(widget)
  if widget._tui_encoded then return widget._tui_encoded end
  local kind = widget._tui_kind
  local defaults = assert(DEFAULTS[kind], "expected a tui primitive")

  local node = { kind = kind, key = widget.key }
  for field, value in pairs(defaults) do node[field] = default(widget[field], value) end
  if fill_in[kind] then fill_in[kind](widget, node) end
  if HAS_CHILD[kind] then
    node.child = encode(assert(widget.child, "tui." .. kind .. " requires a child"))
  end
  return node
end
M.encode = encode

-- Encode a part of the screen that will be shown again. Using the returned value in later
-- screens costs nothing, however large the part is.
function M.frozen(widget)
  return { _tui_encoded = encode(widget) }
end

return M
