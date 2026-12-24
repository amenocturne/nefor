local M = {}

-- What entries looked like when they were last drawn, see opts.entry_look. A picture
-- stays for the next frame and goes away with its entry.
-- ast-grep-ignore: changing-file-variable
local pictures = setmetatable({}, { __mode = "k" })

-- opts.entry_look(entry) names the way an entry is shown now. Set it when
-- entries are never modified in place: each is then drawn once, and again
-- only when its look or its position changes.
local function entry_column(opts, entry, i)
  local look = opts.entry_look and opts.entry_look(entry)
  local picture = look and pictures[entry]
  if picture and picture.i == i and picture.look == look then return picture.column end
  local column = tui.column {
    key = "e" .. i,
    children = { opts.render_entry(entry, i, opts.context) },
  }
  if look then
    column = tui.frozen(column)
    pictures[entry] = { i = i, look = look, column = column }
  end
  return column
end

function M.view(opts)
  opts = opts or {}
  local entries = (opts.entries and opts.entries()) or {}
  local key = opts.key or "chat"
  local gap = opts.gap or 1
  local widgets = {}
  for i, entry in ipairs(entries) do
    widgets[i] = entry_column(opts, entry, i)
  end
  local extra = opts.append
  if type(extra) == "function" then extra = extra() end
  widgets[#widgets + 1] = tui.column { key = "_append", children = extra and { extra } or {} }

  local scroll_widget = tui.scrollable {
    key        = key,
    stick_to   = opts.stick_to or "end",
    selectable = opts.selectable ~= false,
    child      = tui.padding {
      value = opts.padding or { right = 1 },
      child = tui.column { gap = gap, children = widgets },
    },
  }

  if #entries == 0 and opts.append == nil and opts.empty_view ~= nil then
    local empty = opts.empty_view
    if type(empty) == "function" then empty = empty() end
    if empty ~= nil then
      return tui.stack { children = { scroll_widget, empty } }
    end
  end
  return scroll_widget
end

function M.handle(opts, msg)
  opts = opts or {}
  if msg == nil or msg.kind == nil then return nil end
  local key = opts.key or "chat"
  local kind = msg.kind
  if kind == "key.pageup" then
    tui.scroll_by(key, -10); return { state = {} }
  end
  if kind == "key.pagedown" then
    tui.scroll_by(key, 10); return { state = {} }
  end
  if kind == "key.up" then
    tui.scroll_by(key, -1); return { state = {} }
  end
  if kind == "key.down" then
    tui.scroll_by(key, 1); return { state = {} }
  end
  if kind == "key.home" then
    tui.scroll_to(key, 0); return { state = {} }
  end
  if kind == "key.end" then
    tui.scroll_into_view(key); return { state = {} }
  end
  return nil
end

function M.scroll_to_end(opts)
  tui.scroll_into_view((opts and opts.key) or "chat")
end

return M
