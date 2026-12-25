-- How the inspector draws one actor of a workflow and one thing it did, from the records of
-- inspector_state.lua. For some kinds of node `OPTIONS` says what to leave out; anything else
-- is shown as plain data.
local tool_display = require("nefor.tool_display")
local utf8_prefix = require("nefor.utf8_prefix")
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local inspector_state = require("frontend.chat.inspector_state")
local STYLE = common.STYLE
local text = common.text

local M = {}

-- === Values ===

local JSON_NULL = nefor.json.decode("null")

-- Whether there is nothing in it to read. Many nodes say with such a value only that something
-- happened: { value = null }.
local function is_empty(value)
  if value == nil or value == JSON_NULL then return true end
  if type(value) ~= "table" or next(value) == nil then return false end
  for _, field in pairs(value) do
    if not is_empty(field) then return false end
  end
  return true
end

-- Any value as text, to read rather than to parse.
local function encode(value, level)
  if is_empty(value) then return "—" end
  if type(value) ~= "table" then return tostring(value) end
  level = level or 0
  local parts = {}
  if #value > 0 or next(value) == nil then
    for i, item in ipairs(value) do parts[i] = encode(item, level + 1) end
    return "[" .. table.concat(parts, ", ") .. "]"
  end
  for _, key in ipairs(common.sorted_keys(value)) do
    if not is_empty(value[key]) then parts[#parts + 1] = key .. ": " .. encode(value[key], level + 1) end
  end
  local indent = ("  "):rep(level + 1)
  return "{\n" .. indent .. table.concat(parts, ",\n" .. indent) .. "\n" .. ("  "):rep(level) .. "}"
end

local function size_text(value)
  local bytes = #(type(value) == "string" and value or nefor.json.encode(value))
  if bytes < 1024 then return bytes .. " B" end
  return ("%.1f KiB"):format(bytes / 1024)
end

-- Only about as much as fits on a line. Opened, the call shows all of it.
local function in_one_line(value)
  local line, clipped = utf8_prefix.take((encode(value):gsub("%s+", " ")), 160)
  return clipped and line .. "…" or line
end

-- A value that has a text for a person is shown as that text.
local function readable(value)
  for _, field in ipairs { "prompt", "content", "text" } do
    if type(value) == "table" and type(value[field]) == "string" then return value[field] end
  end
  return encode(value)
end

-- === What an actor was given or produced ===

local function type_name(arrival)
  local semantic_type = arrival.semantic_type
  if type(semantic_type) == "table" then return semantic_type.name or encode(semantic_type) end
  return arrival.semantic_type_id
end

local function origin(arrival)
  local lines = {}
  local function add(label, value)
    if value ~= nil and value ~= "" then lines[#lines + 1] = label .. ": " .. encode(value) end
  end
  add("Semantic type", type_name(arrival))
  add("Type id", arrival.semantic_type_id)
  add("Constructor", arrival.constructor_id)
  add("Wire", arrival.wire)
  add("Actor", arrival.from)
  add("Arrival", arrival.arrival_id)
  add("Observed at", arrival.at_ms and arrival.at_ms .. " ms")
  add("Provenance", arrival.provenance)
  return table.concat(lines, "\n")
end

-- With where it came from when `expanded`. Nothing when there is no arrival, or nothing in it.
function M.arrival(title, arrival, expanded)
  if not arrival or is_empty(arrival.value) then return nil end
  return tui.column { gap = 1, children = {
    text(title, STYLE.popup),
    text(readable(arrival.value), STYLE.status, "word"),
    expanded and text(origin(arrival), STYLE.status_dim, "word") or nil,
  } }
end

-- === One thing an actor did ===

local function reasoning(content, live, expanded)
  if not expanded and not live then return "▸ reasoning" end
  return (live and "▼ thinking…" or "▼ reasoning") .. "\n  " .. content:gsub("\n", "\n  ")
end

-- A call in one line, and whether that line is mostly a path.
local function call_line(state, call)
  local display = state.tool_displays[call.name]
  if not display then return "▸ " .. call.name end
  local projection = tool_display.project(display, call.arguments, nil, false)
  local parts = { "▸ " .. projection.label }
  if (projection.primary or "") ~= "" then parts[2] = projection.primary end
  for _, field in ipairs(projection.arguments) do parts[#parts + 1] = field.label .. ": " .. field.value end
  return table.concat(parts, " · "), projection.primary_is_path
end

local function call_widget(state, call, expanded)
  if expanded then
    return text("▼ " .. call.name .. " · " .. call.id .. "\n" .. encode(call.arguments), STYLE.system, "word")
  end
  local line, is_path = call_line(state, call)
  return text(line, STYLE.system, is_path and "tail" or "word")
end

local function tool_result(result, failed, expanded)
  local output, label = result.output, "✓ " .. result.name
  if failed then output, label = result.error, "✗ " .. result.name end
  if expanded then label = label .. " · " .. result.id .. "\n" .. encode(output)
  elseif failed then label = label .. " · failed · " .. in_one_line(output)
  else label = label .. " · completed · " .. size_text(output) .. " hidden" end
  return text(label, failed and STYLE.status_danger or STYLE.status_ok, "word")
end

-- The result of a tool that no model has called.
local function called_by_workflow(item)
  if item.value.text then return nil end
  return text("Called by the workflow itself, not by a model. "
    .. "The result went to the next node or the workflow's output.", STYLE.status_dim, "word")
end

-- Nothing for output that is left out. `options` are those of the node's kind, and `is_last`
-- marks the newest thing shown.
function M.activity(state, run, item, is_last, options)
  local value, kind, expanded = item.value, item.value.kind, state.expanded_details
  if kind == "reasoning" then
    local live = is_last and run.nodes[item.actor_id].status == "working"
    return text(reasoning(value.text, live, expanded), STYLE.reasoning, "word")
  end
  if kind == "tool_call" then return call_widget(state, value.value, expanded or options.whole_calls) end
  if kind == "compaction" then return text(value.text, STYLE.system, "word") end
  if kind == "assistant" then
    return tui.column { children = { text(kind, STYLE.footer), text(value.text, nil, "word") } }
  end

  -- What a tool printed or returned.
  local call = run.capabilities[item.capability_id]
  if call and call.tool_slot then return called_by_workflow(item) end
  if kind == "tool_result" or kind == "error" then
    return tool_result(value.value, kind == "error", expanded or options.whole_calls)
  end
  if options.hide_printed then return nil end
  if options.terminal then return text(value.text, kind == "stderr" and STYLE.status_warn or STYLE.status, "word") end
  return tui.column { children = { text(kind, STYLE.footer), text(value.text, nil, "word") } }
end

-- === One actor ===

-- What differs from the plain drawing, by the kind of node: `terminal` shows what a program
-- prints as a terminal would, `hide_printed` leaves it out, and `whole_calls` shows calls in
-- full.
local OPTIONS = {
  llm = { hide_printed = true },
  ["run-tool"] = { whole_calls = true, terminal = true },
  tools = { whole_calls = true, terminal = true },
  ["process-exec"] = { terminal = true },
  ["shell-script"] = { terminal = true },
}

local RUNS_TOOLS = { ["run-tool"] = true, tools = true }

-- Nothing for a section without values.
local function section(title, values)
  local rows = { text(title, STYLE.popup) }
  for _, name in ipairs(common.sorted_keys(values)) do
    if not is_empty(values[name]) then
      rows[#rows + 1] = text(name .. "\n" .. encode(values[name]), STYLE.status, "word")
    end
  end
  return #rows > 1 and tui.column { gap = 1, children = rows } or nil
end

-- What has arrived, by wire.
local function values_of(arrivals)
  local values = {}
  for wire, arrival in pairs(arrivals) do values[wire] = arrival.value end
  return values
end

local function activities(state, run, actor_id, kind)
  local items = RUNS_TOOLS[kind] and inspector_state.latest_tool_batch(run.nodes[actor_id])
    or inspector_state.activity(run, { [actor_id] = true })
  local rows = {}
  for index, item in ipairs(items) do
    rows[#rows + 1] = M.activity(state, run, item, index == #items, OPTIONS[kind] or {})
  end
  return rows
end

-- All about one actor: what it was made with, received, produced and did.
function M.actor(state, run, actor_id)
  local node = run.nodes[actor_id]
  local kind = inspector_state.factory_kind(node)
  local rows = { text(node.factory .. " · " .. node.status, STYLE.status, "word") }
  local function add(widget) rows[#rows + 1] = widget end

  if kind == "source" then
    add(M.arrival("Content", inspector_state.source_content(node, actor_id), state.expanded_details))
  else
    add(section("Params", node.params))
  end
  add(section("Input", values_of(node.inputs)))
  if kind ~= "source" then add(section("Output", values_of(node.outputs))) end

  local activity = activities(state, run, actor_id, kind)
  if #activity > 0 then
    add(text("Activity", STYLE.popup))
    table.move(activity, 1, #activity, #rows + 1, rows)
  elseif RUNS_TOOLS[kind] then
    add(text("No tools run", STYLE.status_dim))
  end
  return tui.column { gap = 1, children = rows }
end

return M
