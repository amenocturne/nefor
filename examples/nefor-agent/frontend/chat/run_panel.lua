-- The sidebar: a header for each workflow, with its nodes below. What is inside a node shows
-- once it is unfolded (`run.unfolded`). The lead comes first, with the steps that its agent has
-- done something in.
local tui = require("libs.tui.primitives")
local picker = require("libs.tui.widget.picker")
local projection = require("nefor.mag_run_projection")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local short_duration_ms = require("frontend.chat.chat_format").short_duration_ms
local inspector_state = require("frontend.chat.inspector_state")
local runs = require("frontend.chat.runs")
local STYLE = common.STYLE
local text = common.text

local M = {}

-- How a node looks. Killed and failed differ in the inspector's words, not here: both read as
-- stopped, in red.
local LOOK = {
  pending = { glyph = "○", style = STYLE.status_dim },
  waiting = { glyph = "○", style = STYLE.status_dim },
  running = { glyph = "●", style = STYLE.status_warn },
  done    = { glyph = "✓", style = STYLE.status_ok, ended = true },
  failed  = { glyph = "⊗", style = STYLE.status_danger, ended = true },
  killed  = { glyph = "⊗", style = STYLE.status_danger, ended = true },
}

-- === Rows ===
--
-- One list for both drawing and moving the cursor, so that the row under the cursor is always
-- the one a key acts on.

-- The lead's run stays first, and later ones go below it.
local function in_creation_order(all)
  local list = {}
  for _, run in pairs(all) do list[#list + 1] = run end
  table.sort(list, function(a, b)
    if a.started_at_ms ~= b.started_at_ms then return a.started_at_ms < b.started_at_ms end
    return a.run_id < b.run_id
  end)
  return list
end

-- An agent that waits for its workflows is idle, and would look finished.
local function mark_waiting(run, nodes)
  for _, node in ipairs(nodes) do
    local ids = {}
    for i, member in ipairs(node.members) do ids[i] = member.id end
    if node.status == "done" and inspector_state.waits(run, ids) then node.status = "waiting" end
    mark_waiting(run, node.children)
  end
end

-- The lead's graph also has the user in it, and where it begins and ends. None of that is work,
-- and it would look as if something were unfinished. So does a step that wasn't needed yet.
local function steps_of_lead(nodes)
  local steps = {}
  for _, node in ipairs(nodes) do
    for _, step in ipairs(node.children) do
      if step.status ~= "pending" then steps[#steps + 1] = step end
    end
  end
  return steps
end

local function count_ended(nodes)
  local count = 0
  for _, node in ipairs(nodes) do
    if LOOK[node.status].ended then count = count + 1 end
  end
  return count
end

-- An agent that has been silent for long may still be working, or not.
local function stale_text(node, now_ms)
  if #node.members ~= 1 or node.status == "waiting" then return nil end
  local actor = node.members[1].node
  local silent = now_ms - actor.last_activity_ms
  if actor.status == "working" and silent >= inspector_state.STALE_MS then
    return "⚠ stale " .. short_duration_ms(silent)
  end
end

-- A row is { run, done, total } for the header of a run, and { run, node, depth, stale }
-- for a node of it. `first_line` and `end_line` say where it is drawn, for scrolling to it.
function M.rows(state, now_ms)
  local rows = {}
  local line = 3 -- below the padding and the title
  local function add(row, height)
    row.first_line, row.end_line = line, line + height
    line = row.end_line
    rows[#rows + 1] = row
  end
  local function add_node(run, node, depth)
    local stale = stale_text(node, now_ms)
    add({ run = run, node = node, depth = depth, stale = stale }, stale and 2 or 1)
    if not run.unfolded[node.key] then return end
    for _, child in ipairs(node.children) do add_node(run, child, depth + 1) end
  end

  for _, run in ipairs(in_creation_order(state.runs)) do
    if not runs.has_left(run, now_ms) then
      if #rows > 0 then line = line + 1 end -- an empty line between two runs
      local nodes = projection.build_nodes(run)
      if run.principal == "lead" then nodes = steps_of_lead(nodes) end
      mark_waiting(run, nodes)
      add({ run = run, done = count_ended(nodes), total = #nodes }, 1)
      for _, node in ipairs(nodes) do add_node(run, node, 0) end
    end
  end
  return rows
end

-- === Drawing ===

local function name(content, style)
  return tui.expanded { loose = true, child = text(content, style, "ellipsis") }
end

-- The time since it started, unlike a node's, which counts only while it works.
local function header_row(row, now_ms, style)
  local run = row.run
  return tui.row { children = {
    text("MAG " .. short_duration_ms((run.completed_at_ms or now_ms) - run.started_at_ms) .. " ", style),
    name(runs.title(run), style),
    text((" (%d/%d)"):format(row.done, row.total), style),
  } }
end

-- The lead is there as long as nefor, so its time is that of the turn.
local function lead_row(row, now_ms, style, turn_started_at)
  local now = turn_started_at and "● " .. short_duration_ms(now_ms - turn_started_at) or "○ idle"
  return tui.row { children = { text(now .. " ", style), name(runs.title(row.run), style) } }
end

local function node_row(row, now_ms, selected)
  local node, look = row.node, LOOK[row.node.status]
  local style = selected and STYLE.cursor_row or look.style
  local time = short_duration_ms(projection.group_elapsed_ms(node, now_ms) or 0)
  return tui.row { children = {
    text(("  "):rep(row.depth) .. look.glyph .. " ", style),
    text(node.status == "waiting" and "waits" or time, style),
    text(" ", style),
    name(node.name, style),
    text(node.display_count > 1 and " (" .. node.display_count .. ")" or "", style),
  } }
end

local function nothing_running(state, now_ms)
  local can_inspect = runs.last_finished(state.runs, now_ms)
  return text(can_inspect and "Space: inspect last completed run" or "(no active runs)", STYLE.status_dim, "word")
end

function M.view(state)
  local now_ms = clock.now_ms()
  local focused = state.focus == "sidebar"
  local rows = M.rows(state, now_ms)
  local cursor = focused and picker.clamp(state.sidebar_cursor, #rows)

  local title_style = focused and STYLE.popup or STYLE.footer
  local lines = {
    text(focused and "▌ Workflows · focused" or "Workflows", title_style),
    text(("─"):rep(30), title_style),
  }
  local function add(line) lines[#lines + 1] = line end
  for i, row in ipairs(rows) do
    if row.node then
      add(node_row(row, now_ms, i == cursor))
      if row.stale then add(text(("  "):rep(row.depth + 2) .. row.stale, STYLE.status_danger)) end
    else
      if i > 1 then add(text("")) end
      local style = i == cursor and STYLE.cursor_row or STYLE.footer
      local is_lead = row.run.principal == "lead"
      add(is_lead and lead_row(row, now_ms, style, state.turn_started_at) or header_row(row, now_ms, style))
    end
  end
  if #rows == 0 then add(nothing_running(state, now_ms)) end

  return tui.constrained {
    max_width = 36,
    max_width_percent = 40,
    child = tui.scrollable {
      key = "sidebar",
      child = tui.padding { top = 1, right = 1, bottom = 1, left = 1, child = tui.column { children = lines } },
    },
  }
end

-- The line between the chat and the sidebar.
function M.edge()
  return tui.constrained { min_width = 1, max_width = 1, child = tui.fill { char = "│", style = STYLE.footer } }
end

return M
