-- How full the model's context is, as a bar for the status line:
--
--   108k · 12%    272k   │     740k      │872k
--
-- Each part ends at the limit written in it: blue up to the model's usual window, yellow
-- while a larger one is available, red near its end. The used part is painted brighter,
-- under the labels.
local common = require("frontend.chat.common")
local humanize_tokens = require("frontend.chat.chat_format").humanize_tokens

local M = {}

local BLUE = { filled = "#5F87D7", empty = "#20304D", label = "#AFCAFF" }
local YELLOW = { filled = "#D7AF5F", empty = "#463920", label = "#FFE0A0" }
local RED = { filled = "#D75F5F", empty = "#462424", label = "#FFB0B0" }
local DIVIDER = { text = "│", fg = "#D0D0D0", bg = "#181818" }
local LENGTH = 30

-- Where red begins: at 85%, as a round number unless the window is too small for one.
local function red_from(regular, capacity)
  local start = math.floor(capacity * 0.85 / 10000 + 0.5) * 10000
  if start == 0 or start >= capacity then start = math.floor(capacity * 0.85 + 0.5) end
  return math.max(regular, start)
end

local function parts_up_to(regular, capacity)
  local parts = {}
  local function add(limit, color)
    local part, last = { limit = limit, color = color, label = humanize_tokens(limit) }, parts[#parts]
    -- Two limits that round to the same are written in full.
    if last and humanize_tokens(last.limit) == part.label then
      last.label, part.label = tostring(last.limit), tostring(limit)
    end
    parts[#parts + 1] = part
  end
  add(regular, BLUE)
  if regular == capacity then return parts end
  local red = red_from(regular, capacity)
  if red > regular then add(red, YELLOW) end
  add(capacity, RED)
  return parts
end

-- Each part is as wide as its share of the capacity, and at least as its label. The one with
-- the most room makes up for the difference, so that the bar always has the same length.
local function set_widths(parts, capacity)
  local missing = LENGTH - (#parts - 1)
  local target, start = missing, 0
  for _, part in ipairs(parts) do
    part.width = math.max(#part.label, math.floor(target * (part.limit - start) / capacity + 0.5))
    start = part.limit
    missing = missing - part.width
  end
  while missing ~= 0 do
    local roomiest = parts[1]
    for _, part in ipairs(parts) do
      if part.width - #part.label > roomiest.width - #roomiest.label then roomiest = part end
    end
    local step = missing > 0 and 1 or -1
    roomiest.width = roomiest.width + step
    missing = missing - step
  end
  return target
end

local function centered(text, width)
  local left = (width - #text) // 2
  return (" "):rep(left) .. text .. (" "):rep(width - left - #text)
end

local function unknown(text)
  return { text = text, fg = common.C.code, bg = "#30303C" }
end

-- The spans of the bar. `used` is nothing while it isn't known.
local function bar(used, regular, capacity)
  local parts, spans = parts_up_to(regular, capacity), {}
  local cells = set_widths(parts, capacity)
  local filled = used and math.min(cells, math.floor(cells * used / capacity + 0.5))
  local function add(span) if span.text ~= "" then spans[#spans + 1] = span end end
  for i, part in ipairs(parts) do
    if i > 1 then add(DIVIDER) end
    local text = centered(part.label, part.width)
    if used then
      local here = math.min(filled, part.width)
      add { text = text:sub(1, here), fg = "#101010", bg = part.color.filled }
      add { text = text:sub(here + 1), fg = part.color.label, bg = part.color.empty }
      filled = filled - here
    else
      add(unknown(text))
    end
  end
  return spans
end

-- `regular` is the size of the model's window and `maximum` the largest it can be set to.
-- Any of the three may be unknown.
function M.view(used, regular, maximum)
  local capacity = maximum or regular
  return {
    used = used and humanize_tokens(used) or "?",
    percent = used and capacity and tostring(math.floor(100 * used / capacity + 0.5)) or "?",
    bar = capacity and bar(used, regular or capacity, capacity) or { unknown(centered("?", LENGTH)) },
  }
end

return M
