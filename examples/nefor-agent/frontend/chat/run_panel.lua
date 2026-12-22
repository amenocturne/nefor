-- The workflow sidebar: a header per run with its nodes nested below, and the
-- functions the chat reducer calls to follow a run from its `mag.*` events.

local common = require("frontend.chat.common")
local preview_state = require("frontend.chat.preview_state")
local run_projection = require("nefor.mag_run_projection")
local STYLE   = common.STYLE
local CURSOR_ROW_STYLE = common.CURSOR_ROW_STYLE
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = { MAX_WIDTH = 36, LINGER_MS = 2000 }

-- How a node row looks. Killed and failed differ in the inspector's words, not
-- here: both read as stopped, in red.
local LOOK = {
  pending = { glyph = "○", style = STYLE.panel_pending },
  running = { glyph = "●", style = STYLE.panel_running },
  done    = { glyph = "✓", style = STYLE.panel_done },
  failed  = { glyph = "⊗", style = STYLE.panel_error },
  killed  = { glyph = "⊗", style = STYLE.panel_error },
}

local ENDED = { done = true, failed = true, killed = true }

local function fmt_elapsed_ms(ms)
  local seconds = math.max(0, math.floor((ms or 0) / 1000))
  local value, unit
  if seconds < 100 then
    value, unit = seconds, "s"
  elseif seconds < 100 * 60 then
    value, unit = math.floor(seconds / 60), "m"
  elseif seconds < 100 * 60 * 60 then
    value, unit = math.floor(seconds / 3600), "h"
  else
    value, unit = math.min(99, math.floor(seconds / 86400)), "d"
  end
  return string.format("%02d%s", value, unit)
end
M.fmt_elapsed_ms = fmt_elapsed_ms

-- A completed run lingers in the panel for `LINGER_MS` after its
-- `completed_at_ms` so the user can see the final state. Past that
-- window the run is dropped — visually by the view (this helper),
-- structurally by `prune` on the next reducer dispatch.
local function is_expired(run, now_ms)
  return run.completed_at_ms ~= nil
     and (now_ms - run.completed_at_ms) > M.LINGER_MS
end

-- Completed runs leave the active row model after the linger window, but the
-- newest expired run remains structurally retained as a bounded inspection
-- target. A newer completion replaces it; session reset clears the run map.
-- This keeps the main panel quiet without making the just-finished preview
-- unreachable or accumulating an unbounded debug history.
function M.recent_completed(runs, now_ms)
  local newest
  for _, run in pairs(runs) do
    if is_expired(run, now_ms) and (newest == nil or run.completed_at_ms > newest.completed_at_ms
        or (run.completed_at_ms == newest.completed_at_ms and run.run_id > newest.run_id)) then
      newest = run
    end
  end
  return newest and newest.run_id
end

function M.prune(runs, now_ms)
  local kept, recent, dropped = {}, M.recent_completed(runs, now_ms), false
  for run_id, run in pairs(runs) do
    if run_id == recent or not is_expired(run, now_ms) then kept[run_id] = run else dropped = true end
  end
  return dropped and kept or runs
end

-- Whether a timer on the panel is running, so the view must keep repainting.
-- The lead's run lasts the whole session and counts only while it works.
function M.any_active(runs, now_ms)
  for _, run in pairs(runs) do
    if run.principal == "lead" and run.completed_at_ms == nil then
      for _, node in pairs(run.nodes) do
        if node.status == "working" then return true end
      end
    elseif not is_expired(run, now_ms) then return true end
  end
  return false
end

-- The sidebar and model-facing receipts deliberately share the same logical
-- hierarchy, state reduction, and active-time semantics.
local advance_group_activity = run_projection.advance_group_activity
local build_nodes = run_projection.build_nodes
local group_elapsed_ms = run_projection.group_elapsed_ms

local function text(content, style, wrap)
  return tui.text { content = content, style = style, wrap = wrap or "none" }
end

local function name_widget(name, style)
  return tui.expanded { fit = "loose", child = text(name, style, "ellipsis") }
end

local function node_row_widget(row, now_ms, selected)
  local node, look = row.logical_node, LOOK[row.logical_node.status]
  local style = selected and CURSOR_ROW_STYLE or look.style
  local count = node.display_count
  return tui.row { gap = 0, children = {
    text(string.rep("  ", row.depth) .. look.glyph .. " ", style),
    text(fmt_elapsed_ms(group_elapsed_ms(node, now_ms)), style),
    text(" ", style),
    name_widget(node.name, style),
    text(count > 1 and (" (" .. count .. ")") or "", style),
  } }
end

function M.run_title(run)
  if type(run.run_name) == "string" and run.run_name ~= "" then return run.run_name end
  return run.run_id:sub(1, 8)
end

-- Counts the rows under the header, not the actors behind them.
local function count_terminal(nodes)
  local done = 0
  for _, node in ipairs(nodes) do
    if ENDED[node.status] then done = done + 1 end
  end
  return done
end

local function run_header_widget(row, now_ms, selected, active_turn_id)
  local run = row.run
  local style = selected and CURSOR_ROW_STYLE or STYLE.footer
  local lead = run.principal == "lead"
  local extra = (run.rejected > 0 and " ✗" .. run.rejected .. " rej" or "")
    .. (run.noops > 0 and " ⊘" .. run.noops or "")
  -- Total wall time, unlike the node rows, which count only their activity.
  local elapsed = fmt_elapsed_ms((run.completed_at_ms or now_ms) - run.started_at_ms)
  return tui.row { gap = 0, children = {
    text(lead and (active_turn_id and "● " or "○ ") or "MAG ", style),
    text(lead and not active_turn_id and not run.completed_at_ms and "idle" or elapsed, style),
    text(" ", style),
    name_widget(M.run_title(run), style),
    text(string.format(" (%d/%d)", row.done, row.total), style),
    text(extra, style),
  } }
end

local function stale_text(node, now_ms)
  local silent = now_ms - node.last_activity_ms
  if node.status == "working" and silent >= preview_state.STALE_MS then
    return "⚠ stale " .. fmt_elapsed_ms(silent)
  end
end

-- ── sidebar row model (fold state / cursor navigation) ────────────────
--
-- The ordered list of navigable sidebar rows. Single source of truth
-- for BOTH rendering order and cursor navigation — controller.lua indexes
-- into the same list to move the cursor and resolve Enter, so the
-- highlighted row and the row acted on can never drift apart.
--
-- Per-node stored fold state, DEFAULT COLLAPSED: a node's logical children
-- render only while the run's `unfolded[path]` is set (Enter on the node row
-- toggles it — controller.lua). Children of a collapsed node are not rows, so
-- the cursor skips them by construction.
-- Runs render in creation order (started_at_ms, run_id tiebreak), not id
-- order: the turn's main run stays first and ad-hoc eval runs append below
-- instead of alphabetically reshuffling the panel on every one-off.
local function runs_in_creation_order(runs)
  local out = {}
  for run_id in pairs(runs) do out[#out + 1] = run_id end
  table.sort(out, function(a, b)
    local ta, tb = runs[a].started_at_ms, runs[b].started_at_ms
    if ta ~= tb then return ta < tb end
    return a < b
  end)
  return out
end

function M.row_model(state, now_ms)
  local rows = {}
  local runs = state.runs
  -- Content coordinates inside the scrollable. Padding contributes the first
  -- row, then the two fixed title rows. Every navigable row owns its complete
  -- painted range; callers never reconstruct layout from cursor indices.
  local visual_y = 3
  local first_run = true
  local function append(row, height)
    row.visual_start = visual_y
    row.visual_end = visual_y + height
    visual_y = row.visual_end
    rows[#rows + 1] = row
  end
  for _, run_id in ipairs(runs_in_creation_order(runs)) do
    local run = runs[run_id]
    if not is_expired(run, now_ms) then
      if not first_run then visual_y = visual_y + 1 end
      first_run = false
      local nodes = build_nodes(run)
      append({ kind = "run_header", run_id = run_id, run = run, nodes = nodes,
        done = count_terminal(nodes), total = #nodes }, 1)
      local function append_logical_node(group, depth)
        local stale = #group.members == 1 and stale_text(group.members[1].node, now_ms) or nil
        append({ kind = "logical_node", run_id = run_id, logical_node = group, depth = depth,
          stale_text = stale }, stale and 2 or 1)
        if run.unfolded[group.key] then
          for _, child in ipairs(group.children) do append_logical_node(child, depth + 1) end
        end
      end
      for _, node in ipairs(nodes) do
        append_logical_node(node, 0)
      end
    end
  end
  return rows
end

-- Rows disappear as runs expire, so a stored cursor is kept in range. It is 0
-- only when there are no rows.
function M.clamp_cursor(cursor, row_count)
  return math.min(math.max(cursor or 1, 1), row_count)
end

-- The row under the cursor, or nil when there are none, and the cursor itself.
function M.selected_row(state, now_ms)
  local rows = M.row_model(state, now_ms)
  local cursor = M.clamp_cursor(state.sidebar_cursor, #rows)
  return rows[cursor], cursor
end

function M.panel(state)
  local now_ms = tui.now_ms()
  local focused = state.focus == "sidebar"
  local title_style = focused and STYLE.popup_user or STYLE.footer
  local children = {
    text(focused and "▌ Workflows · focused" or "Workflows", title_style),
    text(string.rep("─", 30), title_style),
  }
  local rows = M.row_model(state, now_ms)
  local cursor = focused and M.clamp_cursor(state.sidebar_cursor, #rows)
  for i, row in ipairs(rows) do
    if row.kind == "run_header" then
      if i > 1 then children[#children + 1] = text("") end
      children[#children + 1] = run_header_widget(row, now_ms, i == cursor, state.active_turn_id)
    else
      children[#children + 1] = node_row_widget(row, now_ms, i == cursor)
      if row.stale_text then
        children[#children + 1] = text(string.rep("  ", row.depth + 2) .. row.stale_text, STYLE.panel_stale)
      end
    end
  end
  if #rows == 0 then
    children[#children + 1] = text(M.recent_completed(state.runs, now_ms)
      and "Space: inspect last completed run" or "(no active runs)", STYLE.status_dim, "word")
  end
  return tui.constrained {
    min_width = 28,
    max_width = M.MAX_WIDTH,
    child = tui.scrollable {
      key = "sidebar",
      stick_to = "start",
      scrollbar = "auto",
      selectable = true,
      child = tui.padding {
        value = 1,
        child = tui.column { gap = 0, children = children },
      },
    },
  }
end

function M.vertical_separator()
  return tui.constrained {
    min_width = 1,
    max_width = 1,
    child = tui.fill { char = "│", style = STYLE.panel_separator },
  }
end

-- ── MAG actor-kernel lifecycle ────────────────────────────────────────
--
-- `state.runs[run_id].nodes[actor_id]` is the one record of an actor. The
-- `mag.*` lifecycle events below give it its status and times, and
-- preview_state adds what the actor received, produced and called. The
-- sidebar and the inspector both draw from it, so they cannot disagree.
--
-- An actor is pending when spawned, idle when ready and between activations,
-- working during one, and then done, failed or killed. An end is final: the
-- teardown that follows a finished run changes neither status nor times.

local update_run = preview_state.update_run

local function with_nodes(run, changed, now_ms)
  local nodes = shallow_merge(run.nodes, changed)
  return { nodes = nodes, group_activity = advance_group_activity(run, nodes, now_ms) }
end

local function update_node(state, msg, now_ms, change)
  return update_run(state, msg.run_id, function(run)
    local node = run.nodes[msg.id]
    local patch = node and change(node)
    if not patch then return nil end
    patch.last_activity_ms = now_ms
    return with_nodes(run, { [msg.id] = shallow_merge(node, patch) }, now_ms)
  end)
end

local function ended(node, status, now_ms)
  if ENDED[node.status] then return node end
  return shallow_merge(node, {
    status = status, finished_at_ms = now_ms,
    settled_at_ms = node.settled_at_ms or (node.status == "working" and now_ms or nil),
  })
end

local function add_run(state, run)
  if state.runs[run.run_id] then return state end
  run = shallow_merge({ nodes = {}, logical_nodes = {}, unfolded = {}, arrivals = {}, firings = {},
    capabilities = {}, activity_seq = 0, rejected = 0, noops = 0 }, run)
  return shallow_merge(state, { runs = shallow_merge(state.runs, { [run.run_id] = run }) })
end

function M.run_started(state, msg, now_ms)
  return add_run(state, { run_id = msg.run_id, run_name = msg.run_name, principal = msg.principal,
    scope = msg.scope, started_at_ms = now_ms })
end

-- Runs of a reopened session, known only by how their nodes ended.
function M.restore_terminal(state, msg, now_ms)
  for _, row in ipairs(msg.runs) do
    state = add_run(state, { run_id = row.run_id, run_name = row.run_name, principal = "subagent",
      started_at_ms = now_ms, completed_at_ms = now_ms, status = row.status, terminal_logical_nodes = row.nodes })
  end
  return state
end

function M.nodes_declared(state, msg)
  return update_run(state, msg.run_id, function(run)
    return { logical_nodes = run_projection.merge_declared(run.logical_nodes, msg.nodes) }
  end)
end

function M.actor_spawned(state, msg, now_ms)
  return update_run(state, msg.run_id, function(run)
    local seq = 1 -- spawn order, for runs that declare no nodes
    for _ in pairs(run.nodes) do seq = seq + 1 end
    local node = run.nodes[msg.id] or shallow_merge(preview_state.spawned(msg), { seq = seq })
    return { nodes = shallow_merge(run.nodes, { [msg.id] = shallow_merge(node, {
      status = "pending", last_activity_ms = now_ms,
    }) }) }
  end)
end

function M.actor_ready(state, msg, now_ms)
  return update_node(state, msg, now_ms, function() return { status = "idle" } end)
end

-- An activation starts. `started_at_ms` keeps the first one.
function M.actor_busy(state, msg, now_ms)
  return update_node(state, msg, now_ms, function(node)
    return { status = "working", started_at_ms = node.started_at_ms or now_ms, settled_at_ms = NIL_SENTINEL,
      activation_started_at_ms = node.status == "working" and node.activation_started_at_ms or now_ms }
  end)
end

function M.actor_idle(state, msg, now_ms)
  return update_node(state, msg, now_ms, function(node)
    return node.status == "working" and { status = "idle", settled_at_ms = now_ms } or nil
  end)
end

-- The kill reasons that end the whole run, and what its actors then show.
-- "run_complete" follows mag.run_complete, which has ended the run already.
-- Any other kill changes a run that goes on. An outright kill (killed,
-- reaped) has no run-level event, so its first dead actor ends the run.
local TEARDOWN_STATUS = { run_complete = "done", run_failed = "failed", killed = "killed", reaped = "killed" }

function M.actor_killed(state, msg, now_ms)
  local teardown = TEARDOWN_STATUS[msg.reason]
  return update_run(state, msg.run_id, function(run)
    local node = run.nodes[msg.id]
    if not node then return nil end
    local patch = with_nodes(run, { [msg.id] = ended(node, teardown or "killed", now_ms) }, now_ms)
    if teardown and msg.reason ~= "run_complete" then
      patch.completed_at_ms = run.completed_at_ms or now_ms
      patch.status = run.status or teardown
    end
    return patch
  end)
end

function M.modification_rejected(state, msg)
  return update_run(state, msg.run_id, function(run) return { rejected = run.rejected + 1 } end)
end

function M.modification_noop(state, msg)
  return update_run(state, msg.run_id, function(run) return { noops = run.noops + 1 } end)
end

-- No event ends the actors one by one, so the end of a run ends those still
-- alive. `completed_at_ms` starts the linger that takes the run off the panel.
local function run_ended(state, msg, now_ms, status, node_status, failure)
  return update_run(state, msg.run_id, function(run)
    local nodes = {}
    for id, node in pairs(run.nodes) do nodes[id] = ended(node, node_status, now_ms) end
    return shallow_merge(with_nodes(run, nodes, now_ms), {
      completed_at_ms = run.completed_at_ms or now_ms, status = status, failure = failure,
    })
  end)
end

function M.run_complete(state, msg, now_ms)
  return run_ended(state, msg, now_ms, "success", "done")
end

function M.run_failed(state, msg, now_ms)
  return run_ended(state, msg, now_ms, "failed", "failed", {
    value = msg.error, from = msg.from, at_ms = now_ms, provenance = msg.kind,
  })
end

-- ── fold state (per run and node; default collapsed) ──────────────────

function M.toggle_fold(state, run_id, key)
  return update_run(state, run_id, function(run)
    return { unfolded = shallow_merge(run.unfolded, { [key] = not run.unfolded[key] or NIL_SENTINEL }) }
  end)
end

return M
