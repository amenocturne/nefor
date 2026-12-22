-- How each entry of the transcript is drawn. Most have two looks: a line or two,
-- and all of it after Ctrl+O. A tool call has a third, its raw arguments and
-- result (Ctrl+R or /raw).

local common = require("frontend.chat.common")
local chat_format = require("frontend.chat.chat_format")
local tool_presentation = require("frontend.chat.tool_presentation")
local raw_selector = require("frontend.chat.raw_selector")

local STYLE = common.STYLE
local CODE = { fg = common.C.md_code_fg, bg = common.C.md_code_block_bg }

local M = {}

-- === Pieces ===

local function text(content, style, wrap)
  return tui.text { content = content, style = style, wrap = wrap or "none" }
end

local function stack(rows)
  return tui.column { gap = 0, children = rows }
end

local function indent(value)
  return "  " .. value:gsub("\n", "\n  ")
end

local function code_block(value, wrap)
  return text(chat_format.pad_block(indent(value)), CODE, wrap or "word")
end

local function as_text(value)
  return type(value) == "table" and chat_format.pretty_json(value) or tostring(value)
end

-- === Messages ===

-- `queued` is set for a prompt that waits for the lead (queued_input.lua).
local function user_entry(entry, queued)
  return common.bordered_box(tui.text { content = entry.text, wrap = "word" },
    queued and STYLE.user_chrome_queued or STYLE.user_chrome)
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

-- Always three columns with keys of their own, empty or not. The terminal then
-- keeps each part in place while the others come and go as the answer streams.
local function assistant_entry(entry, expanded, place)
  local key = "transcript-assistant:" .. place
  local body = entry.text ~= "" and common.md(entry.text) or nil
  if body then body.key = key .. ":body" end
  local function slot(name, row) return tui.column { key = name, gap = 0, children = { row } } end
  return stack {
    slot("reason", reasoning_row(entry, expanded, key .. ":reason")),
    slot("body", body),
    slot("foot", not entry.streaming and answer_footer(entry) or nil),
  }
end

local function error_entry(entry)
  return stack {
    text("✗ " .. entry.title, STYLE.status_danger, "word"),
    text("  " .. entry.message, STYLE.status, "word"),
    entry.retryable and text("  You can retry the request.", STYLE.footer, "word") or nil,
  }
end

-- === Tool calls ===

local function tool_style(entry) return entry.error and STYLE.tool_error or STYLE.tool_name end

-- A path that is too long loses its beginning, not the file's name.
local function path_header(entry, projection)
  local style, running = tool_style(entry), entry.output == nil and not entry.error
  return tui.row { gap = 0, children = {
    text("▸ " .. projection.label .. " · ", style),
    tui.expanded { child = text(projection.primary, style, "tail-ellipsis") },
    running and text(" …", style) or nil,
  } }
end

local function tool_collapsed(entry)
  local projection = tool_presentation.projection(entry)
  local has_path = projection.primary_is_path and (projection.primary or "") ~= ""
  local rows = {}
  if has_path and entry.name ~= "mag-apply" then
    rows[1] = path_header(entry, projection)
  else
    rows[1] = text("▸ " .. tool_presentation.title(entry), tool_style(entry), projection.primary_is_path and "tail" or "none")
  end
  if entry.error then
    rows[2] = text("  error:", STYLE.status_danger)
    local message = as_text(entry.output)
    if message ~= "" then rows[3] = text(indent(message), STYLE.status_danger, "word") end
  end
  return stack(rows)
end

local function tool_raw(entry)
  local rows = { text("▼ " .. entry.name, tool_style(entry)), text("  input:", STYLE.footer) }
  local arguments = as_text(entry.arguments)
  if arguments ~= "" then rows[#rows + 1] = code_block(arguments) end
  if entry.output == nil and not entry.error then
    rows[#rows + 1] = text("  running...", STYLE.footer)
    return stack(rows)
  end
  rows[#rows + 1] = entry.error and text("  error:", STYLE.status_danger) or text("  output:", STYLE.footer)
  local output = as_text(entry.output)
  if output ~= "" then rows[#rows + 1] = code_block(output) end
  return stack(rows)
end

local function tool_expanded(entry, raw)
  local projection = tool_presentation.projection(entry)
  local result = projection.result
  local rows = {
    text("▼ " .. tool_presentation.title(entry), tool_style(entry), projection.primary_is_path and "char" or "word"),
  }
  local function add(row) rows[#rows + 1] = row end
  local function add_fields(fields)
    for _, field in ipairs(fields or {}) do add(text("  " .. field.label .. ": " .. field.value, STYLE.footer, "word")) end
  end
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

-- The glyph and the color say how it ended. The rest is in the expanded look.
local function graph_result_header(entry, glyph)
  local name = entry.run_name ~= "" and entry.run_name or entry.run_id
  local parts = { glyph .. "mag result [async]", entry.invocation_label or name }
  if entry.duration_ms then parts[3] = chat_format.format_wall_clock_duration_ms(entry.duration_ms) end
  return text(table.concat(parts, " · "),
    entry.status == "failed" and STYLE.graph_result_error or STYLE.graph_result_name)
end

local function node_table(nodes)
  local width = 0
  for _, node in ipairs(nodes) do width = math.max(width, #node.id) end
  local lines = { "nodes:" }
  for _, node in ipairs(nodes) do
    lines[#lines + 1] = "  " .. node.id .. (" "):rep(width - #node.id) .. "  " .. (node.role or "")
  end
  return table.concat(lines, "\n")
end

local function graph_result_expanded(entry)
  local count = #entry.nodes
  local rows = {
    graph_result_header(entry, "◇ "),
    code_block("run_id: " .. entry.run_id .. "\nnodes:  " .. count .. (count == 1 and " node" or " nodes")),
  }
  if count > 0 then rows[#rows + 1] = code_block(node_table(entry.nodes)) end
  if entry.status == "failed" then
    rows[#rows + 1] = text("  error:", STYLE.status_danger)
    if type(entry.error) == "string" and entry.error ~= "" then rows[#rows + 1] = code_block(entry.error) end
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

local function compaction_header(entry, glyph)
  local parts = { glyph .. COMPACTION_TITLE[entry.status] }
  if entry.trigger then parts[#parts + 1] = entry.trigger end
  if entry.provider and entry.model then parts[#parts + 1] = entry.provider .. "/" .. entry.model
  else parts[#parts + 1] = entry.provider or entry.model end
  local label = table.concat(parts, " · ")
  if entry.status ~= "complete" then return text(label, STYLE.system) end
  -- What the model remembers from before this line is the summary.
  return tui.row { gap = 1, children = {
    text(label, STYLE.compaction_separator),
    tui.expanded { child = tui.fill { char = "─", style = STYLE.compaction_separator } },
  } }
end

local function compaction_entry(entry, expanded)
  local rows = { compaction_header(entry, expanded and "▼ " or "▸ ") }
  if (entry.display_summary or "") ~= "" then rows[2] = text("  " .. entry.display_summary, STYLE.footer, "word") end
  if expanded then
    local details = { strategy = entry.strategy, model_context_artifact = entry.model_context_artifact, metadata = entry.metadata }
    rows[#rows + 1] = code_block(chat_format.pretty_json(details), "none")
  end
  return stack(rows)
end

-- === Every entry ===

-- Whether to leave the entry out for now. A call that starts a workflow shows
-- once it is known how the workflow goes on.
function M.is_hidden(entry)
  return entry.kind == "tool_call" and entry.output == nil
    and entry.display ~= nil and entry.display.lifecycle == "delayed"
end

-- `place` is the entry's place in the transcript. `raw_tool_id` is the call that
-- shows its raw arguments and result.
function M.render(entry, place, expanded, queued, raw_tool_id)
  if entry.kind == "tool_call" then
    if expanded then return tool_expanded(entry, raw_tool_id == entry.id) end
    return tool_collapsed(entry)
  elseif entry.kind == "graph_result" then
    if expanded then return graph_result_expanded(entry) end
    return stack { graph_result_header(entry, "◆ ") }
  elseif entry.kind == "agents_md" then
    return instructions_entry(entry, expanded)
  elseif entry.kind == "compaction" then
    return compaction_entry(entry, expanded)
  elseif entry.kind == "error" then
    return error_entry(entry)
  elseif entry.role == "assistant" then
    return assistant_entry(entry, expanded, place)
  elseif entry.role == "user" then
    return user_entry(entry, queued)
  end
  return text("[" .. entry.text .. "]", STYLE.system, "word")
end

return M
