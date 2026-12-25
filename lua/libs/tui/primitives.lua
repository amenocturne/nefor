-- The widgets the terminal knows, as functions:
--
--   tui.column { children = { tui.text { content = "Hello" }, tui.fill { char = "─" } } }
--
-- What each can have is in plugins/nefor-tui/src/widgets, and each returns what is sent to the
-- terminal. A color is "#rrggbb".
local M = {}

-- `{ a, b and c or nil }` has a gap where nothing is.
local function without_gaps(items)
  local last, result = 0, {}
  for index in pairs(items) do last = math.max(last, index) end
  for index = 1, last do result[#result + 1] = items[index] end
  return nefor.json.mark_array(result)
end

for _, kind in ipairs {
  "text", "spans", "markdown", "fill", "column", "row", "stack", "expanded", "padding", "constrained",
  "anchored", "scrollable", "text_input",
} do
  M[kind] = function(widget)
    widget.kind = kind
    if widget.children then widget.children = without_gaps(widget.children) end
    if widget.spans then widget.spans = without_gaps(widget.spans) end
    return widget
  end
end

return M
