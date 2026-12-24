-- How the inspector draws one actor of a workflow and one thing it did, from the
-- records inspector_state.lua keeps. A node type can have a profile that says what
-- to leave out; anything else is shown as plain data.
local tool_display = require("nefor.tool_display")
local utf8_prefix = require("nefor.utf8_prefix")
local tui = require("libs.tui.primitives")
local common = require("frontend.chat.common")
local inspector_state = require("frontend.chat.inspector_state")
local STYLE = common.STYLE

local M = {}

-- Any value as text, to read rather than to parse.
local function encode(value, depth, seen)
  if type(value) == "string" then return value end
  if type(value) ~= "table" then return tostring(value == nil and "—" or value) end
  depth, seen = depth or 0, seen or {}
  if seen[value] then return "<cycle>" end
  seen[value] = true
  local keys, array = {}, true
  for k in pairs(value) do keys[#keys + 1] = k; if type(k) ~= "number" then array = false end end
  table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
  local parts = {}
  for _, k in ipairs(keys) do
    local rendered = encode(value[k], depth + 1, seen)
    parts[#parts + 1] = array and rendered or (tostring(k) .. ": " .. rendered)
  end
  seen[value] = nil
  if array then return "[" .. table.concat(parts, ", ") .. "]" end
  if #parts == 0 then return "{}" end
  local indent = string.rep("  ", depth + 1)
  return "{\n" .. indent .. table.concat(parts, ",\n" .. indent)
    .. "\n" .. string.rep("  ", depth) .. "}"
end

local function value_size(value)
  if value == nil then return 0 end
  return #(type(value) == "string" and value or nefor.json.encode(value) or encode(value))
end

local function size_text(bytes)
  if bytes < 1024 then return tostring(bytes) .. " B" end
  return string.format("%.1f KiB", bytes / 1024)
end

local function concise_error(value)
  local text = encode(value):gsub("%s+", " ")
  local prefix, clipped = utf8_prefix.take(text, 160)
  return clipped and (prefix .. "…") or prefix
end

-- The text of a tool call or its result, and whether a call's text is a path.
local function tool_value(value, result, state, options)
  local expanded = options.force_details or state.expanded_details
  local name = tostring(value.name or "tool")
  local id = value.id and " · " .. tostring(value.id) or ""
  if result then
    local failed = value.error ~= nil
    local output = failed and value.error or value.output
    local label = (failed and "✗ " or "✓ ") .. name
    if expanded then return label .. id .. "\n" .. encode(output) end
    if failed then return label .. " · failed · " .. concise_error(output) end
    return label .. " · completed · " .. size_text(value_size(output)) .. " hidden"
  end
  if expanded then return "▼ " .. name .. id .. "\n" .. encode(value.arguments) end
  local contract = state.tool_displays[value.name]
  if not contract then return "▸ " .. name end
  local projection = tool_display.project(contract, value.arguments, nil, false)
  local parts = { "▸ " .. tostring(projection.label or name) }
  if projection.primary and projection.primary ~= "" then parts[2] = projection.primary end
  for _, field in ipairs(projection.arguments or {}) do parts[#parts + 1] = field.label .. ": " .. field.value end
  return table.concat(parts, " · "), projection.primary_is_path == true
end

local function reasoning_value(text, state, live)
  if not state.expanded_details and not live then return "▸ reasoning" end
  return (live and "▼ thinking…" or "▼ reasoning") .. "\n  " .. text:gsub("\n", "\n  ")
end

local function semantic_name(semantic_type, semantic_type_id)
  if type(semantic_type) == "table" then
    return semantic_type.name or encode(semantic_type)
  end
  return semantic_type_id
end

-- Values that carry text for a person are shown as that text.
local function readable_value(value)
  for _, field in ipairs { "prompt", "content", "text" } do
    if type(value) == "table" and type(value[field]) == "string" then return value[field] end
  end
  return encode(value)
end

-- Something an actor was given or produced, with where it came from when
-- `expanded`.
local function fact_widget(title, fact, expanded)
  if type(fact) ~= "table" then return nil end
  local children = {
    tui.text { content = title, style = STYLE.popup_user, wrap = "none" },
    tui.text { content = readable_value(fact.value), style = STYLE.status, wrap = "word" },
  }
  if expanded then
    local details = {}
    local function add(label, value)
      if value ~= nil and value ~= "" then details[#details + 1] = label .. ": " .. encode(value) end
    end
    add("Semantic type", semantic_name(fact.semantic_type, fact.semantic_type_id))
    add("Type id", fact.semantic_type_id)
    add("Constructor", fact.constructor_id)
    add("Wire", fact.wire)
    add("Actor", fact.from)
    add("Arrival", fact.arrival_id)
    add("Observed at", fact.at_ms and (tostring(fact.at_ms) .. " ms") or nil)
    add("Provenance", fact.provenance)
    if #details > 0 then children[#children + 1] = tui.text {
      content = table.concat(details, "\n"), style = STYLE.status_dim, wrap = "word" }
    end
  end
  return tui.column { gap = 1, children = children }
end

M.fact = fact_widget

local function result_text(reply, ref)
  if reply and reply.status == "ready" then return reply.text end
  if ref.disposition == "never_model_facing" then
    return "Not sent to the model (" .. ref.status .. "): " .. ref.reason
  end
  if reply and reply.status == "error" then return "Model-facing tool result unavailable: " .. reply.code end
  return "Loading model-facing tool result…"
end

local function value_widget(key, value)
  return tui.text { content = tostring(key) .. "\n" .. encode(value), style = STYLE.status, wrap = "word" }
end

local function section(title, values, render)
  local keys = {}
  for key in pairs(values) do keys[#keys + 1] = key end
  if #keys == 0 then return nil end
  table.sort(keys)
  local children = { tui.text { content = title, style = STYLE.popup_user, wrap = "none" } }
  for _, key in ipairs(keys) do children[#children + 1] = render(key, values[key]) end
  return tui.column { gap = 1, children = children }
end

-- What differs from the plain drawing, by node type: `source` shows only what the
-- node holds, `terminal` shows output as a terminal would, `force_details` shows
-- calls in full, `hide_tool_streams` leaves their output out.
local RENDER_PROFILES = {
  source = { source = true },
  llm = { hide_tool_streams = true },
  ["run-tool"] = { force_details = true, terminal = true },
  ["process-exec"] = { terminal = true },
  ["shell-script"] = { terminal = true },
}

-- `refs` collects every tool result shown, so that inspector_results can fetch
-- the texts and the next paint has them.
local function result_widget(state, ref, name, refs)
  refs[#refs + 1] = ref
  local key = inspector_state.result_key(ref)
  local reply = key and (state.popup.tool_results or {})[key]
  local children = {
    tui.text { content = tostring(name or "tool") .. " · " .. ref.tool_call_id, style = STYLE.system },
    tui.text { content = result_text(reply, ref), style = STYLE.status, wrap = "word" },
  }
  if reply and reply.full_tool_output_unavailable then
    children[#children + 1] = tui.text { content = "Full tool output unavailable", style = STYLE.status }
  end
  return tui.column { gap = 0, children = children }
end

local function arrival_renderer(state, run_id, refs)
  return function(key, arrival)
    local slots, slot_refs = inspector_state.result_slots(state, run_id, arrival.arrival_id)
    if not slots then return value_widget(key, arrival.value) end
    local children = { tui.text { content = key, style = STYLE.status_dim } }
    for index, result in ipairs(slots) do
      local ref = slot_refs[index]
      children[#children + 1] = ref and result_widget(state, ref, result.name, refs)
        or tui.text { content = encode(result), style = STYLE.status, wrap = "word" }
    end
    return tui.column { gap = 0, children = children }
  end
end

-- All about one actor: what it was made with, received, produced and did.
function M.node(state, run_id, actor_id, refs)
  local node = inspector_state.node(state, run_id, actor_id)
  local kind = inspector_state.factory_kind(node)
  local profile = RENDER_PROFILES[kind] or {}
  local children = { tui.text { content = tostring(node.factory or "actor") .. " · " .. node.status,
    style = STYLE.status, wrap = "word" } }
  local function add(widget) children[#children + 1] = widget end
  local render_arrival = arrival_renderer(state, run_id, refs)
  if profile.source then
    add(fact_widget("Content", node.last_output, state.expanded_details))
    add(section("Input", node.inputs, render_arrival))
  else
    add(section("Params", node.params, value_widget))
    add(section("Input", node.inputs, render_arrival))
    add(section("Output", node.outputs, render_arrival))
  end
  local items = kind == "run-tool" and inspector_state.latest_tool_batch(node)
    or inspector_state.merged(state, run_id, { [actor_id] = true })
  local activity = {}
  for index, item in ipairs(items) do
    activity[#activity + 1] = M.activity(item, state, node, index == #items, profile, refs)
  end
  if #activity > 0 then
    add(tui.text { content = "Activity", style = STYLE.popup_user, wrap = "none" })
    for _, widget in ipairs(activity) do add(widget) end
  elseif kind == "run-tool" then
    add(tui.text { content = "No tools run", style = STYLE.status_dim, wrap = "none" })
  end
  return tui.column { gap = 1, children = children }
end

-- One thing an actor did, or nil for output the view leaves out. `options` is
-- a render profile; `is_last` marks the newest activity shown.
function M.activity(item, state, node, is_last, options, refs)
  local value, kind = item.value, item.value.kind
  local result = kind == "tool_result" or kind == "error"
  local stream = kind == "stdout" or kind == "stderr"
  if result or stream then
    local call = inspector_state.capability(state, item.capability_id)
    if call and call.tool_slot then
      -- Such a call answers the model. Show the text the model read, never the
      -- raw output or stream it was cut from.
      if stream then return nil end
      local ref = inspector_state.tool_result_ref(state, call.run_id, call.tool_slot.firing_id,
        call.tool_slot.index, call.actor_id)
      if ref then return result_widget(state, ref, value.value.name, refs) end
      return tui.text { content = "Called by the workflow itself, not by a model. The result went to the next node or the workflow's output.",
        style = STYLE.status_dim, wrap = "word" }
    end
  end
  if stream and options.hide_tool_streams then return nil end

  if kind == "reasoning" then
    return tui.text { content = reasoning_value(value.text, state, node.status == "working" and is_last),
      style = STYLE.reasoning, wrap = "word" }
  elseif kind == "tool_call" or result then
    local content, primary_is_path = tool_value(value.value, result, state, options)
    local wrap = "word"
    if primary_is_path then wrap = state.expanded_details and "char" or "tail" end
    local style = STYLE.system
    if result then style = kind == "error" and STYLE.tool_error or STYLE.status_ok end
    return tui.text { content = content, style = style, wrap = wrap }
  elseif stream and options.terminal then
    return tui.text { content = value.text,
      style = kind == "stderr" and STYLE.status_warn or STYLE.status, wrap = "word" }
  elseif kind == "diagnostic" and value.value.kind == "validation" then
    local diagnostic = value.value
    return tui.text { content = "validation attempt " .. tostring(diagnostic.attempt or "?")
      .. (state.expanded_details and "\nviolations:\n" .. encode(diagnostic.violations) or " · details hidden"),
      style = STYLE.tool_error, wrap = "word" }
  elseif kind == "diagnostic" then
    return tui.text { content = encode(value.value), style = STYLE.status_dim, wrap = "word" }
  end
  return tui.column { gap = 0, children = {
    tui.text { content = kind, style = STYLE.footer, wrap = "none" },
    tui.text { content = value.text, wrap = "word" },
  } }
end

return M
