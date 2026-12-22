-- Constructors keep the authoring shape available to the config. Only encode
-- translates it to the native WidgetDescription wire shape.
local M = {}

local defaults = {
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

for kind in pairs(defaults) do
  M[kind] = function(props)
    props._tui_kind = kind
    return props
  end
end

local function array(items, convert)
  local result = {}
  for i = 1, rawlen(items) do
    if items[i] ~= nil then result[#result + 1] = convert(items[i]) end
  end
  return nefor.json.mark_array(result)
end

local function color(value)
  if value == nil or value == "reset" then return value end
  if type(value) == "number" then return { indexed = value } end
  if type(value) == "table" then
    return { rgb = { value.r or 0, value.g or 0, value.b or 0 } }
  end
  local r, g, b = value:match("^#(%x%x)(%x%x)(%x%x)$")
  assert(r, "expected a #rrggbb color")
  return { rgb = { tonumber(r, 16), tonumber(g, 16), tonumber(b, 16) } }
end

local function default(value, fallback)
  if value == nil then return fallback end
  return value
end

local function style(props)
  return {
    fg = color(props.fg), bg = color(props.bg),
    bold = default(props.bold, false), italic = default(props.italic, false),
    underline = default(props.underline, false), reverse = default(props.reverse, false),
    strikethrough = default(props.strikethrough, false),
  }
end

local function color_fields(props, fields)
  if props == nil then return nil end
  local result = {}
  for _, field in ipairs(fields) do result[field] = color(props[field]) end
  return result
end

local function spans(items)
  return array(items, function(span) return { text = span.text, style = style(span) } end)
end

local function theme(props)
  if props == nil then return nil end
  local result = {}
  for _, field in ipairs({ "bold", "italic", "code", "code_block", "link", "blockquote", "list_marker", "strikethrough" }) do
    if props[field] ~= nil then result[field] = style(props[field]) end
  end
  for i = 1, 6 do
    local field = "h" .. i
    local heading = props[field]
    if heading ~= nil then
      local prefix = heading.prefix
      result[field] = {
        style = style(heading),
        prefix = prefix and prefix ~= "" and prefix:sub(1, (utf8.offset(prefix, 2) or (#prefix + 1)) - 1) or nil,
      }
    end
  end
  return result
end

local function dimension(value)
  if value == nil then return "intrinsic" end
  if type(value) == "number" then return { cells = math.floor(value) } end
  local percent = tonumber(value:match("^%s*(%d+)%s*%%%s*$"))
  assert(percent and percent <= 100, "expected a dimension between 0% and 100%")
  return { percent = percent }
end

local function enum(value)
  return (value:gsub("-", "_"))
end

local function encode(root)
  if root._tui_encoded then return root._tui_encoded end
  local kind = root._tui_kind
  local props = assert(defaults[kind], "expected a tui primitive")
  local node = { kind = kind, key = root.key }
  for field, value in pairs(props) do node[field] = default(root[field], value) end

  if kind == "text" or kind == "fill" then
    if kind == "text" then
      node.content = root.content
    else
      assert(type(root.char) == "string" and root.char ~= "", "tui.fill requires a nonempty char")
      node.char = root.char
    end
    if root.style ~= nil then node.style = style(root.style) end
  elseif kind == "spans" then
    node.spans = spans(root.spans)
  elseif kind == "markdown" then
    node.source, node.theme = root.source, theme(root.theme)
  elseif kind == "animation" then
    assert(#root.frames > 0, "tui.animation requires at least one frame")
    node.frames = array(root.frames, function(frame)
      if type(frame) == "string" then return { text = frame } end
      assert(#frame > 0, "tui.animation span frame must not be empty")
      return { spans = spans(frame) }
    end)
    node.duration_ms, node.iterations = math.floor(root.duration_ms), root.iterations
    assert(node.duration_ms > 0, "tui.animation requires a positive duration_ms")
    assert(node.iterations == nil or node.iterations > 0, "tui.animation requires positive iterations or nil")
  elseif kind == "column" or kind == "row" or kind == "stack" then
    node.children = array(default(root.children, {}), encode)
  elseif kind == "padding" then
    local value = default(root.value, 0)
    for _, side in ipairs({ "top", "right", "bottom", "left" }) do
      node[side] = math.floor(type(value) == "table" and default(value[side], 0) or value)
    end
  elseif kind == "constrained" then
    for _, field in ipairs({ "min_width", "max_width", "min_height", "max_height" }) do
      if root[field] ~= nil then node[field] = math.floor(root[field]) end
    end
  elseif kind == "align" then
    node.alignment = enum(node.alignment)
  elseif kind == "anchored" then
    node.anchor = enum(node.anchor)
    node.offset_x, node.offset_y = math.modf(node.offset_x), math.modf(node.offset_y)
    node.width, node.height = dimension(root.width), dimension(root.height)
  elseif kind == "scrollable" then
    assert(node.key, "tui.scrollable requires a key")
    node.stick_to, node.on_scroll = root.stick_to, root.on_scroll
    node.style = color_fields(root.style, { "scrollbar_fg", "scrollbar_bg", "thumb" })
  elseif kind == "text_input" then
    assert(node.key, "tui.text_input requires a key")
    node.min_lines = math.floor(node.min_lines)
    node.max_lines = math.floor(default(root.max_lines, node.min_lines))
    assert(node.min_lines >= 1 and node.max_lines >= node.min_lines, "invalid tui.text_input line bounds")
    node.on_change, node.on_submit, node.placeholder = root.on_change, root.on_submit, root.placeholder
    node.style = color_fields(root.style, { "fg", "bg", "cursor", "selection_bg", "placeholder" })
  end

  if node.wrap then node.wrap = enum(node.wrap) end
  if node.gap then node.gap = math.floor(node.gap) end
  if node.flex then node.flex = math.floor(node.flex) end
  if kind == "padding" or kind == "expanded" or kind == "constrained"
      or kind == "align" or kind == "anchored" or kind == "scrollable" then
    node.child = encode(assert(root.child, "tui." .. kind .. " requires a child"))
  end
  return node
end

M.encode = encode

-- Encode a part of the view that will be shown again. Using the returned value
-- in later views costs nothing, however large the part is.
function M.frozen(root)
  return { _tui_encoded = encode(root) }
end

return M
