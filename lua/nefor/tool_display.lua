-- How the chat shows the calls of a tool. The tool says it, in its `display`:
--
--   compact = { label = "read", primary = FIELD }    one line; `primary` can be left out
--   expanded = { label = "read", fields = { FIELD, ... } }    the opened call
--   result = { kind = "content", fields = { FIELD, ... } }    the fields, or all of it if none
--         or { kind = "receipt", text = "file written", fields = ... }    a text in its place
--   lifecycle = "delayed"    the call shows once it has a result
--
-- FIELD is { label, select, kind }, which `field` makes:
--
--   select   { source = "args" or "result", path }: a name, a list of names on the way to it,
--            or "$" for everything; `fallback`, another { source, path }, if nothing is there
--   kind     "text", "scalar", "status", "path", "list", "bytes" (a number of them, or how
--            long the value is) or "structured" (as JSON)
--   max_lines, max_bytes    how much of a long "text" shows, before a `…`. They only say how
--            the opened call looks: the user can always see the whole result, and the model
--            reads what the config's limits say
--   omit     "missing": no field when nothing is there
--
-- `primary` can also be { parts = { { text = "lines " }, FIELD, ... } }, one after another.

local dense = require("nefor.json_copy").dense
local utf8_prefix = require("nefor.utf8_prefix")

local M = {}

-- A list of fields. An empty one needs this, or it would go over the bus as an object.
function M.fields(list)
  nefor.json.mark_array(list)
  return list
end

-- `extra` has `omit` and the bounds of a text.
function M.field(label, source, path, kind, extra)
  local field = { label = label, select = { source = source, path = path }, kind = kind }
  for key, value in pairs(extra or {}) do field[key] = value end
  return field
end

-- All the arguments, for a tool without a display.
function M.generic(name)
  return {
    compact = { label = name },
    expanded = { label = name, fields = M.fields { M.field("arguments", "args", "$", "structured") } },
    result = { kind = "content", fields = M.fields {} },
  }
end

-- === What is wrong with a display ===
--
-- Each function returns what is wrong with a part, or nil. `where` is the part's name.

local function set(...)
  local names = {}
  for _, name in ipairs { ... } do names[name] = true end
  return names
end

local FIELD_KINDS = set("text", "scalar", "status", "path", "bytes", "list", "structured")
local SOURCES = set("args", "result")

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function positive_integer(value)
  return math.type(value) == "integer" and value > 0
end

local function not_only(value, known, where)
  if type(value) ~= "table" then return where .. " must be a table" end
  for key in pairs(value) do
    if not known[key] then return where .. " has unknown field `" .. tostring(key) .. "`" end
  end
end

local function wrong_items(list, where, wrong_item)
  if not dense(list) then return where .. " must be a JSON array" end
  for i, item in ipairs(list) do
    local problem = wrong_item(item, where .. "[" .. i .. "]")
    if problem then return problem end
  end
end

local function wrong_name(name, where)
  if not nonempty(name) then return where .. " must be a non-empty string" end
end

local function wrong_path(path, where)
  if type(path) ~= "table" then return wrong_name(path, where) end
  if #path == 0 then return where .. " must be a non-empty string or string list" end
  return wrong_items(path, where, wrong_name)
end

local function wrong_place(place, where, known)
  local problem = not_only(place, known, where)
  if problem then return problem end
  if not SOURCES[place.source] then return where .. ".source must be `args` or `result`" end
  return wrong_path(place.path, where .. ".path")
end

local function wrong_selector(selector, where)
  local problem = wrong_place(selector, where, set("source", "path", "fallback"))
  if problem or selector.fallback == nil then return problem end
  return wrong_place(selector.fallback, where .. ".fallback", set("source", "path"))
end

local function wrong_bounds(field, where)
  for _, bound in ipairs { "max_lines", "max_bytes" } do
    if field[bound] ~= nil then
      if field.kind ~= "text" then return where .. "." .. bound .. " is only valid for text" end
      if not positive_integer(field[bound]) then return where .. "." .. bound .. " must be a positive integer" end
    end
  end
end

local function wrong_field(field, where)
  local problem = not_only(field, set("label", "select", "kind", "omit", "max_lines", "max_bytes"), where)
    or wrong_name(field.label, where .. ".label")
    or wrong_selector(field.select, where .. ".select")
  if problem then return problem end
  if not FIELD_KINDS[field.kind] then return where .. ".kind is unknown" end
  if field.omit ~= nil and field.omit ~= "missing" then return where .. ".omit must be `missing`" end
  return wrong_bounds(field, where)
end

local function wrong_part(part, where)
  if type(part) ~= "table" or part.text == nil then return wrong_field(part, where) end
  if type(part.text) ~= "string" then return where .. ".text must be a string" end
  return not_only(part, set("text"), where)
end

local function wrong_primary(primary, where)
  if type(primary) ~= "table" or primary.parts == nil then return wrong_field(primary, where) end
  return not_only(primary, set("parts"), where) or wrong_items(primary.parts, where .. ".parts", wrong_part)
end

local function wrong_compact(compact, where)
  local problem = not_only(compact, set("label", "primary"), where) or wrong_name(compact.label, where .. ".label")
  if problem or compact.primary == nil then return problem end
  return wrong_primary(compact.primary, where .. ".primary")
end

local function wrong_expanded(expanded, where)
  return not_only(expanded, set("label", "fields"), where)
    or wrong_name(expanded.label, where .. ".label")
    or wrong_items(expanded.fields, where .. ".fields", wrong_field)
end

local function wrong_result(result, where)
  local problem = not_only(result, set("kind", "text", "fields"), where)
  if problem then return problem end
  if result.kind == "receipt" then
    problem = wrong_name(result.text, where .. ".text")
  elseif result.kind ~= "content" then
    problem = where .. ".kind must be `content` or `receipt`"
  elseif result.text ~= nil then
    problem = where .. ".text is only valid for a receipt"
  end
  return problem or wrong_items(result.fields, where .. ".fields", wrong_field)
end

local function wrong_display(display)
  local problem = not_only(display, set("compact", "expanded", "result", "lifecycle"), "display")
  if problem then return problem end
  if display.lifecycle ~= nil and display.lifecycle ~= "delayed" then
    return "display.lifecycle must be `delayed` when present"
  end
  return wrong_compact(display.compact, "display.compact")
    or wrong_expanded(display.expanded, "display.expanded")
    or wrong_result(display.result, "display.result")
end

-- Returns true, or nil and what is wrong.
function M.validate(display)
  local problem = wrong_display(display)
  if problem then return nil, problem end
  return true
end

-- === What the chat shows of one call ===

local function value_at(place, call)
  local value = call[place.source]
  if place.path == "$" then return value end
  local names = type(place.path) == "table" and place.path or { place.path }
  for _, name in ipairs(names) do
    if type(value) ~= "table" then return nil end
    value = value[name]
  end
  return value
end

local function selected(selector, call)
  local value = value_at(selector, call)
  if value == nil and selector.fallback then return value_at(selector.fallback, call) end
  return value
end

local function json_text(value)
  if type(value) ~= "table" then return tostring(value) end
  return nefor.json.encode(value) or ""
end

local function bounded_text(value, field)
  local max_lines, max_bytes = field.max_lines or math.huge, field.max_bytes or math.huge
  local kept, lines = {}, 0
  for line in (tostring(value) .. "\n"):gmatch("(.-)\n") do
    lines = lines + 1
    if lines <= max_lines then kept[lines] = line end
  end
  local text, cut = utf8_prefix.take(table.concat(kept, "\n"), max_bytes)
  if cut or lines > max_lines then return text .. "\n…" end
  return text
end

local function size_text(bytes)
  if bytes < 1024 then return bytes .. " B" end
  return ("%.1f KiB"):format(bytes / 1024)
end

local function list_text(list)
  local texts = {}
  for i, item in ipairs(list) do texts[i] = json_text(item) end
  return table.concat(texts, " · ")
end

local function text_of(field, value)
  if field.kind == "text" then return bounded_text(value or "", field) end
  if field.kind == "bytes" then return size_text(type(value) == "number" and value or #json_text(value or "")) end
  if field.kind == "structured" then return json_text(value or {}) end
  if field.kind == "list" and type(value) == "table" then return list_text(value) end
  return value == nil and "" or tostring(value)
end

local function shown_field(field, call)
  local value = selected(field.select, call)
  if value == nil and field.omit == "missing" then return nil end
  return { label = field.label, value = text_of(field, value), kind = field.kind }
end

local function shown_fields(fields, call)
  local shown = {}
  for _, field in ipairs(fields) do shown[#shown + 1] = shown_field(field, call) end
  return shown
end

-- Returns the text, and whether it is a path. Nothing, if a part of it is missing.
local function shown_primary(primary, call)
  if not primary.parts then
    local shown = shown_field(primary, call)
    if shown then return shown.value, shown.kind == "path" end
    return nil
  end
  local texts = {}
  for i, part in ipairs(primary.parts) do
    local shown = part.text and { value = part.text } or shown_field(part, call)
    if not shown then return nil end
    texts[i] = shown.value
  end
  return table.concat(texts), false
end

local function shown_result(result, call, fields, failed)
  if failed then return { kind = "content", text = json_text(call.result or ""), error = true } end
  if call.result == nil then return { kind = "running" } end
  if result.kind == "receipt" then return { kind = "receipt", text = result.text } end
  return { kind = "content", text = #fields == 0 and json_text(call.result) or "" }
end

-- `display` is one that `validate` accepted. `result` is nil as long as the tool runs.
function M.project(display, args, result, failed)
  local call = { args = args or {}, result = result }
  local shown = {
    label = display.compact.label,
    expanded_label = display.expanded.label,
    arguments = shown_fields(display.expanded.fields, call),
    result_fields = shown_fields(display.result.fields, call),
  }
  if display.compact.primary then
    shown.primary, shown.primary_is_path = shown_primary(display.compact.primary, call)
  end
  shown.result = shown_result(display.result, call, shown.result_fields, failed)
  return shown
end

return M
