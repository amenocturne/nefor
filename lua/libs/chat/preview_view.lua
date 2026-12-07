-- TUI-owned rendering of the TUI's local projection of generic MAG facts.
-- No factory or producer supplies presentation instructions.
local utf8_prefix = require("nefor.utf8_prefix")
local common = require("libs.chat.common")
local preview_state = require("libs.chat.preview_state")
local STYLE = common.STYLE

local M = {}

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
  if type(value) == "string" then return #value end
  if type(nefor) == "table" and type(nefor.json) == "table"
      and type(nefor.json.encode) == "function" then
    local ok, encoded = pcall(nefor.json.encode, value)
    if ok and type(encoded) == "string" then return #encoded end
  end
  return #encode(value)
end

local function size_text(bytes)
  if bytes < 1024 then return tostring(bytes) .. " B" end
  return string.format("%.1f KiB", bytes / 1024)
end

local function tool_parts(value)
  value = type(value) == "table" and value or { value = value }
  local fn = type(value["function"]) == "table" and value["function"] or nil
  return value, value.name or (fn and fn.name), value.id or value.tool_call_id,
    value.arguments or value.args or (fn and fn.arguments)
end

local function concise_error(value)
  local text = encode(value):gsub("%s+", " ")
  local prefix, clipped = utf8_prefix.take(text, 160)
  return clipped and (prefix .. "…") or prefix
end

local function tool_value(value, result, ctx)
  local expanded = ctx.force_details == true or ctx.state.expanded_details == true
  local original, name, id, args = tool_parts(value)
  if result then
    local failed = original.error ~= nil
    local output = failed and original.error
      or original.output or original.result or original.content or original.value or original
    local label = (failed and "✗ " or "✓ ") .. tostring(name or "tool")
    if not expanded then
      if failed then return label .. " · failed · " .. concise_error(output) end
      return label .. " · completed · " .. size_text(value_size(output)) .. " hidden"
    end
    return label .. (id and (" · " .. tostring(id)) or "") .. "\n" .. encode(output)
  end
  local label = "▸ " .. tostring(name or "tool")
  if not expanded then
    local display = require("nefor.tool_display")
    local contract = type(ctx.state.tool_displays) == "table"
      and ctx.state.tool_displays[name] or nil
    local projection = display.project(contract, args, nil, false)
    if projection then
      label = "▸ " .. tostring(projection.label or name or "tool")
      if projection.primary and projection.primary ~= "" then
        label = label .. " · " .. projection.primary
      end
    end
    local fields = {}
    for _, field in ipairs((projection and projection.arguments) or {}) do
      fields[#fields + 1] = field.label .. ": " .. field.value
    end
    return (#fields > 0 and (label .. " · " .. table.concat(fields, " · ")) or label),
      projection and projection.primary_is_path == true
  end
  return "▼ " .. tostring(name or "tool") .. (id and (" · " .. tostring(id)) or "")
    .. "\n" .. encode(args ~= nil and args or original)
end

local function reasoning_value(value, ctx)
  local text = tostring(value or "")
  local expanded = ctx.state.expanded_details == true
  local working = ctx.node.status == "working" or ctx.node.status == "running"
  local live = working and ctx.is_last
  if not expanded and not live then return "▸ reasoning" end
  return (live and "▼ thinking…" or "▼ reasoning") .. "\n  "
    .. text:gsub("\n", "\n  ")
end

M.format_value = encode

local function semantic_name(semantic_type, semantic_type_id)
  if type(semantic_type) == "table" then
    return semantic_type.name or encode(semantic_type)
  end
  return semantic_type_id
end

local function readable_value(value, _semantic_type)
  if type(value) == "table" and type(value.prompt) == "string" then return value.prompt end
  if type(value) == "table" and type(value.content) == "string" then return value.content end
  if type(value) == "table" and type(value.text) == "string" then return value.text end
  return encode(value)
end

local function fact_widget(title, fact, expanded)
  if type(fact) ~= "table" then return nil end
  local children = {
    tui.text { content = title, style = STYLE.popup_user, wrap = "none" },
    tui.text { content = readable_value(fact.value, fact.semantic_type), style = STYLE.status, wrap = "word" },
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
    return "Full tool output unavailable: " .. (reply and reply.code or "not loaded")
  end
  if reply and reply.status == "error" then return "Model-facing tool result unavailable: " .. reply.code end
  return "Loading model-facing tool result…"
end

local function section_keys(values)

  local keys = {}
  for key in pairs(values or {}) do
    if key ~= "last" then keys[#keys + 1] = key end
  end
  if #keys == 0 and values and values.last ~= nil then keys[1] = "last" end
  table.sort(keys)
  return keys
end

local function section(title, values, render, visit)
  local keys = section_keys(values)
  if #keys == 0 then return nil end
  if visit then
    if render then for _, key in ipairs(keys) do render(key) end end
    return nil
  end
  local children = { tui.text { content = title, style = STYLE.popup_user, wrap = "none" } }
  for _, key in ipairs(keys) do
    children[#children + 1] = (render and render(key)) or tui.text {
      content = tostring(key) .. "\n" .. encode(values[key]), style = STYLE.status, wrap = "word",
    }
  end
  return tui.column { gap = 1, children = children }
end

local function factory_kind(factory)
  return tostring(factory or ""):gsub("^nefor%.factory%.", "")
end

local RENDER_PROFILES = {
  source = { source = true },
  llm = { hide_tool_streams = true },
  ["run-tool"] = { force_details = true, terminal = true },
  ["process-exec"] = { terminal = true },
  ["shell-script"] = { terminal = true },
}

local function render_profile(node)
  local profile = {}
  for key, value in pairs(RENDER_PROFILES[factory_kind(node.factory)] or {}) do
    profile[key] = value
  end
  return profile
end

local function result_widget(state, ref, name)
  local results = state.popup and state.popup.tool_results
  local reply = results and results[preview_state.result_key(ref)]
  local children = {
    tui.text { content = tostring(name or "tool") .. " · " .. ref.tool_call_id, style = STYLE.system },
    tui.text { content = result_text(reply, ref), style = STYLE.status, wrap = "word" },
  }
  if reply and reply.full_tool_output_unavailable then
    children[#children + 1] = tui.text { content = "Full tool output unavailable", style = STYLE.status }
  end
  return tui.column { gap = 0, children = children }
end

local function arrival_artifact_widget(state, ref)
  local cached = state.popup and state.popup.arrival_artifacts
  local reply = cached and cached[preview_state.arrival_artifact_key(ref)]
  local text = reply and (reply.status == "ready" and reply.text or reply.code)
    or "Original arrival artifact not loaded"
  return tui.column { gap = 0, children = {
    tui.text { content = "Original arrival artifact", style = STYLE.system },
    tui.text { content = text, style = STYLE.status, wrap = "word" },
  } }
end

local function arrival_renderer(state, run_id, arrival_id, values, visit)
  return function(key)
    local id = arrival_id(key)
    local slots, refs = preview_state.result_slots(state, run_id, id)
    local artifact = preview_state.arrival_artifact_ref(state, run_id, id)
    if not refs and not artifact then return nil end
    if visit then
      if artifact then visit(artifact) end
      for index in ipairs(slots or {}) do if refs[index] then visit(refs[index]) end end
      return nil
    end
    local children = { tui.text { content = tostring(key), style = STYLE.status_dim } }
    if refs then
      for index, result in ipairs(slots) do
        local ref = refs[index]
        children[#children + 1] = ref and result_widget(state, ref, result.name)
          or tui.text { content = encode(result), style = STYLE.status, wrap = "word" }
      end
    else
      children[#children + 1] = tui.text { content = encode(values[key]), style = STYLE.status, wrap = "word" }
    end
    if artifact then children[#children + 1] = arrival_artifact_widget(state, artifact) end
    return tui.column { gap = 0, children = children }
  end
end

function M.node(state, run_id, actor_id, options, visit)

  local node = preview_state.node(state, run_id, actor_id)
  if not node then
    if not visit then return tui.text { content = "Node is no longer available.", style = STYLE.status_dim } end
    return nil
  end
  local profile = render_profile(node)
  for key, value in pairs(options or {}) do profile[key] = value end
  local children = {}
  if not visit then
    children[1] = tui.text { content = tostring(node.factory or "actor") .. " · " .. tostring(node.status or "pending"),
      style = STYLE.status, wrap = "word" }
  end
  local function add(widget) if widget then children[#children + 1] = widget end end
  if profile.source then
    if not visit then add(fact_widget("Content", node.source_fact, state.expanded_details == true)) end
  elseif not visit then
    add(section("Params", node.params))
  end
  add(section("Input", node.inputs, arrival_renderer(state, run_id,
    function(key) return (node.input_arrivals or {})[key] end, node.inputs, visit), visit))
  if not profile.source then
    add(section("Output", node.outputs, arrival_renderer(state, run_id, function(key)
      local fact = (node.output_facts or {})[key]
      return fact and fact.arrival_id
    end, node.outputs, visit), visit))
  end
  local items
  if factory_kind(node.factory) == "run-tool" then
    items = preview_state.latest_tool_batch(state, run_id, actor_id)
  else
    items = preview_state.merged(state, run_id, function(id) return id == actor_id end)
  end
  local activity = {}
  for index, item in ipairs(items) do
    local widget = M.activity(item, state, node, index == #items, profile, visit)
    if widget then activity[#activity + 1] = widget end
  end
  if visit then return nil end
  if #activity > 0 then
    children[#children + 1] = tui.text { content = "Activity", style = STYLE.popup_user, wrap = "none" }
    for _, widget in ipairs(activity) do children[#children + 1] = widget end
  elseif factory_kind(node.factory) == "run-tool" then
    children[#children + 1] = tui.text { content = "No tools run", style = STYLE.status_dim, wrap = "none" }
  end
  return tui.column { gap = 1, children = children }
end

function M.activity(item, state, node, is_last, options, visit)
  local value = item.item and item.item.value
  local kind = type(value) == "table" and value.kind or nil
  local result = kind == "tool_result" or kind == "result" or kind == "error"
  local stream = kind == "stdout" or kind == "stderr"
  local ref = (result or stream) and preview_state.activity_result_ref(state, item.item)
  -- Streams are another path to the pre-allocation body, not model-facing text.
  if ref and stream then return nil end
  if visit then
    if ref then visit(ref) end
    return nil
  end
  if ref then
    local _, name = tool_parts(value.value)
    return result_widget(state, ref, name)
  end
  local owner = item.item and (state.capability_owners or {})[item.item.capability_id]
  if owner and owner.tool_slot and (result or stream) then
    if stream then return nil end
    return tui.text { content = "Tool result disposition not established", style = STYLE.status_dim }
  end
  if options and options.hide_tool_streams
      and (kind == "stdout" or kind == "stderr") then return nil end
  if kind == "reasoning" then
    return tui.text { content = reasoning_value(value.text, {
      state = state, node = node or {}, is_last = is_last,
    }), style = STYLE.reasoning, wrap = "word" }
  elseif kind == "tool_call" or kind == "call"
      or kind == "tool_result" or kind == "result" or kind == "error" then
    local content, primary_is_path = tool_value(value.value, result, {
      state = state, node = node or {}, force_details = options and options.force_details,
    })
    return tui.text { content = content, style = result and (kind == "error" and STYLE.tool_error or STYLE.status_ok)
      or STYLE.system, wrap = (not result and primary_is_path)
        and (state.expanded_details == true and "char" or "tail") or "word" }
  elseif (kind == "stdout" or kind == "stderr") and options and options.terminal then
    local content = type(value.text) == "string" and value.text or encode(value)
    return tui.text { content = content,
      style = kind == "stderr" and STYLE.status_warn or STYLE.status, wrap = "word" }
  elseif kind == "diagnostic" and type(value.value) == "table" then
    local diagnostic = value.value
    if diagnostic.kind == "validation" then
      local content = "validation attempt " .. tostring(diagnostic.attempt or "?")
      if state.expanded_details == true then
        content = content .. "\nviolations:\n" .. encode(diagnostic.violations)
      else
        content = content .. " · details hidden"
      end
      return tui.text { content = content, style = STYLE.tool_error, wrap = "word" }
    end
    return tui.text { content = encode(diagnostic), style = STYLE.status_dim, wrap = "word" }
  end
  local label = kind or item.binding
  local content
  if type(value) == "table" and type(value.text) == "string" then content = value.text
  elseif type(value) == "table" and value.value ~= nil then content = encode(value.value)
  else content = encode(value) end
  return tui.column { gap = 0, children = {
    tui.text { content = tostring(label or "activity"), style = STYLE.footer, wrap = "none" },
    tui.text { content = content, wrap = "word" },
  } }
end

return M
