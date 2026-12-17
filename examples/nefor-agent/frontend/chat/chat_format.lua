local M = {}

-- Pretty-print a Lua table as 2-space-indented JSON-ish text. Used by
-- the tool expanded view to render structured `input` payloads.
-- Strings are quoted, numbers and booleans render verbatim, nested
-- tables nest one indent level. Arrays vs objects are distinguished
-- by whether the table has a numeric `[1]` key (the JSON-decoded
-- shape from nefor-protocol is reliable).
function M.pretty_json(value, indent)
  indent = indent or 0
  local pad   = string.rep("  ", indent)
  local pad_n = string.rep("  ", indent + 1)
  local t = type(value)
  if t == "string" then
    return string.format("%q", value)
  end
  if t == "number" or t == "boolean" then
    return tostring(value)
  end
  if t == "nil" then
    return "null"
  end
  if t ~= "table" then
    return string.format("%q", tostring(value))
  end
  local n = 0
  for _ in pairs(value) do n = n + 1 end
  if n == 0 then
    return "{}"
  end
  local is_array = (#value == n)
  if is_array then
    local parts = {}
    for i = 1, #value do
      parts[i] = pad_n .. M.pretty_json(value[i], indent + 1)
    end
    return "[\n" .. table.concat(parts, ",\n") .. "\n" .. pad .. "]"
  end
  local keys = {}
  for k, _ in pairs(value) do
    if type(k) == "string" then keys[#keys + 1] = k end
  end
  table.sort(keys)
  local parts = {}
  for _, k in ipairs(keys) do
    parts[#parts + 1] = string.format("%s%q: %s",
      pad_n, k, M.pretty_json(value[k], indent + 1))
  end
  return "{\n" .. table.concat(parts, ",\n") .. "\n" .. pad .. "}"
end

function M.humanize_duration_ms(ms)
  if ms == nil then return nil end
  ms = math.max(0, math.floor(ms))
  if ms < 1000 then return tostring(ms) .. "ms" end

  local remaining = math.floor(ms / 1000)
  local days = math.floor(remaining / 86400)
  if days > 999 then return "999d+" end
  local units = {
    { suffix = "d", seconds = 86400 },
    { suffix = "h", seconds = 3600 },
    { suffix = "m", seconds = 60 },
    { suffix = "s", seconds = 1 },
  }
  local parts = {}
  for _, unit in ipairs(units) do
    local value = math.floor(remaining / unit.seconds)
    if value > 0 then
      parts[#parts + 1] = tostring(value) .. unit.suffix
      remaining = remaining % unit.seconds
      if #parts == 2 then break end
    end
  end
  return table.concat(parts)
end

function M.format_wall_clock_duration_ms(ms)
  if ms == nil then return nil end
  local total_seconds = math.max(0, math.floor(ms / 1000))
  if total_seconds < 60 then return tostring(total_seconds) .. "s" end

  local days = math.floor(total_seconds / 86400)
  local hours = math.floor(total_seconds / 3600) % 24
  local minutes = math.floor(total_seconds / 60) % 60
  local seconds = total_seconds % 60
  if days > 0 then
    return string.format("%02dd %02dh %02dm %02ds", days, hours, minutes, seconds)
  end
  if hours > 0 then
    return string.format("%02dh %02dm %02ds", hours, minutes, seconds)
  end
  return string.format("%02dm %02ds", minutes, seconds)
end

function M.humanize_tokens(n)
  if n == nil then return nil end
  if n < 1000 then return tostring(n) end
  if n < 1000000 then return tostring(math.floor(n / 1000)) .. "k" end
  return string.format("%.1fM", n / 1000000)
end

-- Pad every line of `text` with trailing spaces to the longest line's
-- width so a styled bg renders as a rectangle instead of ragging out
-- to per-line content widths. Callers render with `wrap = "none"`
-- when this matters; padding only fixes natural-line raggedness, not
-- post-wrap raggedness.
function M.pad_block(text)
  if type(text) ~= "string" or #text == 0 then return text end
  local lines = {}
  for line in text:gmatch("([^\n]*)") do
    lines[#lines + 1] = line
  end
  if #lines > 0 and lines[#lines] == "" then
    table.remove(lines, #lines)
  end
  local max_w = 0
  for _, l in ipairs(lines) do
    if #l > max_w then max_w = #l end
  end
  for i, l in ipairs(lines) do
    if #l < max_w then
      lines[i] = l .. string.rep(" ", max_w - #l)
    end
  end
  return table.concat(lines, "\n")
end

-- Pretty-print an args table from a `chat.tool.popup_request` event
-- so the popup body shows a human-legible summary of the call.
-- Stringy values render verbatim; nested tables get a compact `{...}`
-- placeholder rather than a recursive dump (most tools take flat args,
-- and a long nested blob would blow up the popup anyway).
function M.format_args(args)
  if args == nil then return "" end
  if type(args) ~= "table" then return tostring(args) end
  local keys = {}
  for k, _ in pairs(args) do
    if type(k) == "string" then keys[#keys + 1] = k end
  end
  table.sort(keys)
  if #keys == 0 then
    local arr = {}
    for _, v in ipairs(args) do arr[#arr + 1] = tostring(v) end
    if #arr == 0 then return "{}" end
    return "[" .. table.concat(arr, ", ") .. "]"
  end
  local parts = {}
  for _, k in ipairs(keys) do
    local v = args[k]
    local rendered
    if type(v) == "table" then
      rendered = "{...}"
    elseif type(v) == "string" then
      rendered = string.format("%q", v)
    else
      rendered = tostring(v)
    end
    parts[#parts + 1] = k .. " = " .. rendered
  end
  return table.concat(parts, "\n")
end

return M
