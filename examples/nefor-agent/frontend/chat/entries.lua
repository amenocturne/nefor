-- How each entry of the transcript is drawn. Most have two looks: a line or two,
-- and all of it after Ctrl+O. A tool call has a third, its raw arguments and
-- result (Ctrl+R or /raw).

local cells = require("libs.tui.cells")
local tui = require("libs.tui.primitives")
local box = require("libs.tui.box")
local common = require("frontend.chat.common")
local chat_format = require("frontend.chat.chat_format")
local tool_presentation = require("frontend.chat.tool_presentation")
local raw_selector = require("frontend.chat.raw_selector")

local STYLE = common.STYLE
local text = common.text

local M = {}

-- === Pieces ===

local function stack(rows)
  return tui.column { children = rows }
end

local function indent(value)
  return "  " .. value:gsub("\n", "\n  ")
end

local function code_block(value, wrap)
  return text(indent(value:gsub("\n$", "")), STYLE.code, wrap or "word")
end

local function as_text(value)
  return type(value) == "table" and chat_format.pretty_json(value) or tostring(value)
end

-- === Messages ===

local function user_entry(entry)
  return box.around(text(entry.text, nil, "word"), entry.unread == "queued" and STYLE.user_queued or STYLE.user)
end

-- Reasoning opens by itself while it is all there is of the answer.
local function reasoning_row(entry, expanded, key)
  local reasoning = entry.reasoning
  if not reasoning or reasoning.text == "" then return nil end
  local live = reasoning.streaming and entry.text == ""
  if not live and not expanded then return text("▸ reasoning", STYLE.footer) end
  local body = text(indent(reasoning.text), STYLE.reasoning, "word")
  body.key = key
  return stack { text(live and "▼ thinking…" or "▼ reasoning", STYLE.footer), body }
end

-- "▣ <model> · <duration> · <speed>", as far as they are known.
local function answer_footer(entry)
  local parts = {}
  if entry.model then parts[#parts + 1] = entry.model end
  if entry.duration_ms then parts[#parts + 1] = chat_format.humanize_duration_ms(entry.duration_ms) end
  if entry.output_tokens and entry.duration_ms and entry.duration_ms > 0 then
    parts[#parts + 1] = math.floor(entry.output_tokens * 1000 / entry.duration_ms + 0.5) .. " tok/s"
  end
  return #parts > 0 and text("▣ " .. table.concat(parts, " · "), STYLE.footer) or nil
end

local function broke_off_row()
  return text("— the answer broke off here, asking again —", STYLE.system, "word")
end

-- What came of the answer before it broke off, above the next attempt.
local function attempt_before(entry)
  if not entry.broken_off then return nil end
  return stack { common.markdown(entry.broken_off), broke_off_row() }
end

-- Always the same columns with keys of their own, empty or not. The terminal then
-- keeps each part in place while the others come and go as the answer streams.
local function assistant_entry(entry, expanded, place)
  local key = "transcript-assistant:" .. place
  local body = entry.text ~= "" and common.markdown(entry.text) or nil
  if body then body.key = key .. ":body" end
  local function slot(name, row) return tui.column { key = name, children = { row } } end
  return stack {
    slot("before", attempt_before(entry)),
    slot("reason", reasoning_row(entry, expanded, key .. ":reason")),
    slot("body", body),
    slot("broke_off", entry.asking_again and broke_off_row() or nil),
    slot("foot", not entry.streaming and answer_footer(entry) or nil),
  }
end

local function error_entry(entry)
  return stack {
    text("✗ " .. entry.title, STYLE.status_danger, "word"),
    text("  " .. entry.message, STYLE.status, "word"),
    entry.passes and text("  You can retry the request.", STYLE.footer, "word") or nil,
  }
end

-- === Tool calls ===

local function tool_style(entry) return entry.error and STYLE.status_danger or STYLE.tool_name end

-- A path that is too long loses its beginning, not the file's name.
local function path_header(entry, projection)
  local style = tool_style(entry)
  return tui.row { children = {
    text("▸ " .. projection.label .. " · ", style),
    tui.expanded { child = text(projection.primary, style, "tail_ellipsis") },
    entry.output == nil and text(" …", style) or nil,
  } }
end

local function tool_collapsed(state, entry)
  local projection = tool_presentation.projection(state, entry)
  local is_path = projection.primary_is_path
  local rows
  if is_path and projection.primary ~= "" then
    rows = { path_header(entry, projection) }
  else
    rows = { text("▸ " .. tool_presentation.title(entry, projection), tool_style(entry), is_path and "tail" or "none") }
  end
  if entry.error then
    rows[2] = text("  error:", STYLE.status_danger)
    if entry.output ~= "" then rows[3] = text(indent(as_text(entry.output)), STYLE.status_danger, "word") end
  end
  return stack(rows)
end

-- The arguments and the result as they are.
local function tool_raw(entry)
  local arguments, output = as_text(entry.arguments), entry.output and as_text(entry.output)
  local rows = {
    text("▼ " .. entry.name, tool_style(entry)),
    text("  input:", STYLE.footer),
    arguments ~= "" and code_block(arguments) or nil,
  }
  local function add(row) rows[#rows + 1] = row end
  if not output then
    add(text("  running...", STYLE.footer))
  else
    add(entry.error and text("  error:", STYLE.status_danger) or text("  output:", STYLE.footer))
    if output ~= "" then add(code_block(output)) end
  end
  return stack(rows)
end

local function tool_expanded(state, entry)
  local projection = tool_presentation.projection(state, entry)
  local raw = entry.id == state.raw_tool_id
  local result = projection.result
  local rows = {}
  local function add(row) rows[#rows + 1] = row end
  local function add_fields(fields)
    for _, field in ipairs(fields) do add(text("  " .. field.label .. ": " .. field.value, STYLE.footer, "word")) end
  end

  add(text("▼ " .. tool_presentation.title(entry, projection), tool_style(entry),
    projection.primary_is_path and "char" or "word"))
  add_fields(projection.arguments)
  if result.kind == "running" then
    add(text("  running...", STYLE.footer))
  elseif result.kind == "receipt" then
    add(text("  ✓ " .. result.text, STYLE.footer, "word"))
  else
    add(result.error and text("  error:", STYLE.status_danger) or text("  result:", STYLE.footer))
    if result.text ~= "" then add(code_block(result.text)) end
  end
  add_fields(projection.result_fields)
  add(text(raw_selector.hint(entry, raw), STYLE.footer))
  if raw then add(tool_raw(entry)) end
  return stack(rows)
end

-- === Workflow results ===

local STOPPED_BY_ITSELF = { failed = true, ["cut off"] = true }

local function graph_result_header(entry, glyph)
  local name = entry.run_name ~= "" and entry.run_name or entry.run_id
  local parts = { glyph .. "mag result [async]", entry.invocation_label or name }
  if entry.status == "stopped" then parts[#parts + 1] = "stopped" end
  if entry.duration_ms then parts[#parts + 1] = chat_format.format_wall_clock_duration_ms(entry.duration_ms) end
  return text(table.concat(parts, " · "),
    STOPPED_BY_ITSELF[entry.status] and STYLE.status_danger or STYLE.graph_result)
end

local function graph_result_collapsed(entry)
  return stack {
    graph_result_header(entry, "◆ "),
    entry.status == "cut off" and text(indent(entry.error), STYLE.status_danger, "word") or nil,
  }
end

local function node_table(nodes)
  local width, lines = 0, { "nodes:" }
  for _, node in ipairs(nodes) do width = math.max(width, cells.width(node.id)) end
  for _, node in ipairs(nodes) do
    lines[#lines + 1] = "  " .. cells.pad(node.id, width) .. "  " .. (node.role or "")
  end
  return table.concat(lines, "\n")
end

local function graph_result_expanded(entry)
  local count = #entry.nodes
  local rows = { graph_result_header(entry, "◇ ") }
  if count == 0 then
    rows[2] = code_block("run_id: " .. entry.run_id)
  else
    rows[2] = code_block("run_id: " .. entry.run_id .. "\nnodes:  " .. count .. (count == 1 and " node" or " nodes"))
    rows[3] = code_block(node_table(entry.nodes))
  end
  if STOPPED_BY_ITSELF[entry.status] then
    rows[#rows + 1] = text("  error:", STYLE.status_danger)
    if (entry.error or "") ~= "" then rows[#rows + 1] = code_block(entry.error) end
  end
  return stack(rows)
end

-- === Instruction files and compactions ===

local function instructions_entry(entry, expanded)
  local header = text((expanded and "▼" or "▸") .. " instructions(" .. entry.path .. ")", STYLE.footer)
  if not expanded or entry.text == "" then return stack { header } end
  return stack { header, code_block(entry.text, "none") }
end

local COMPACTION_TITLE = {
  pending = "context compacting...",
  complete = "context compacted",
  failed = "context compaction failed",
  interrupted = "context compaction interrupted",
}

local function compaction_header(entry)
  local label = ("%s · %s · %s/%s"):format(COMPACTION_TITLE[entry.status], entry.trigger, entry.provider, entry.model)
  if entry.status ~= "complete" then return text(label, STYLE.system) end
  -- What the model remembers from before this line is the summary.
  return tui.row { gap = 1, children = {
    text(label, STYLE.user),
    tui.expanded { child = tui.fill { char = "─", style = STYLE.user } },
  } }
end

local function compaction_entry(entry)
  local rows = { compaction_header(entry) }
  if entry.summary then rows[2] = text("  " .. entry.summary, STYLE.footer, "word") end
  return stack(rows)
end

-- === Every entry ===

-- Whether to leave the entry out for now. A call that starts a workflow shows
-- once it is known how the workflow goes on.
function M.is_hidden(state, entry)
  if entry.kind ~= "tool_call" or entry.output ~= nil then return false end
  local display = state.tool_displays[entry.name]
  return display ~= nil and display.lifecycle == "delayed"
end

-- `place` is the entry's place in the transcript.
function M.render(state, entry, place)
  local expanded = state.expanded_details
  if entry.kind == "tool_call" then
    return expanded and tool_expanded(state, entry) or tool_collapsed(state, entry)
  elseif entry.kind == "graph_result" then
    return expanded and graph_result_expanded(entry) or graph_result_collapsed(entry)
  elseif entry.kind == "agents_md" then
    return instructions_entry(entry, expanded)
  elseif entry.kind == "compaction" then
    return compaction_entry(entry)
  elseif entry.kind == "error" then
    return error_entry(entry)
  elseif entry.role == "assistant" then
    return assistant_entry(entry, expanded, place)
  elseif entry.role == "user" then
    return user_entry(entry)
  end
  return text("[" .. entry.text .. "]", STYLE.system, "word")
end

return M
