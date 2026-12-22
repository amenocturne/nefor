-- Run-panel sidebar widget: renders the active kernel runs as a column
-- of run headers and recursively nested logical nodes, and owns the pure-state mutators
-- (mag_run_started, actor_* transitions, mag_run_complete, prune) the
-- chat reducer calls.

local common = require("frontend.chat.common")
local preview_state = require("frontend.chat.preview_state")
local run_projection = require("nefor.mag_run_projection")
local STYLE   = common.STYLE
local CURSOR_ROW_STYLE = common.CURSOR_ROW_STYLE
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = { MAX_WIDTH = 36, LINGER_MS = 2000 }

local GLYPHS = {
  pending = "○",
  running = "●",
  done    = "✓",
  error   = "✗",
  skipped = "⊘",
  -- A killed actor is a deliberate termination, distinct from a failed
  -- one. Both share the ⊗ glyph — the distinction rides the row's label
  -- text ("killed" vs "failed"), not the shape — so a failed run reads red
  -- and terminated without inventing a second glyph.
  killed  = "⊗",
  failed  = "⊗",
  -- MAG member activity states (mag.actor_busy / mag.actor_idle): `working`
  -- is a live activation (ticks its current activation's elapsed), `idle` is
  -- constructed-between-activations (renders quietly, no timer). The agent
  -- loop's members visibly take turns instead of all ticking the run's
  -- wall clock.
  working = "●",
  idle    = "·",
}
-- Exported for the agent-view popup header (popups.lua) so the status
-- glyph vocabulary stays single-sourced.
M.GLYPHS = GLYPHS

local NODE_STYLE = {
  pending = STYLE.panel_pending,
  running = STYLE.panel_running,
  done    = STYLE.panel_done,
  error   = STYLE.panel_error,
  skipped = STYLE.panel_skipped,
  killed  = STYLE.panel_error,
  failed  = STYLE.panel_error,
  working = STYLE.panel_running,
  idle    = STYLE.status_dim,
}

-- Node statuses that count as terminal (drive the done/total counter and
-- freeze the elapsed timer).
local TERMINAL_STATUS = {
  done = true, error = true, skipped = true, killed = true, failed = true,
}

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
local function newest_expired_id(runs, now_ms)
  local newest_id, newest_at
  for run_id, run in pairs(runs) do
    if is_expired(run, now_ms) and (newest_at == nil
        or run.completed_at_ms > newest_at
        or (run.completed_at_ms == newest_at and run_id > newest_id)) then
      newest_id, newest_at = run_id, run.completed_at_ms
    end
  end
  return newest_id
end

function M.recent_completed(runs, now_ms)
  local run_id = newest_expired_id(runs, now_ms)
  return run_id, run_id and runs[run_id] or nil
end

function M.prune(runs, now_ms)
  local retained = newest_expired_id(runs, now_ms)
  local pruned = nil
  for run_id, run in pairs(runs) do
    if is_expired(run, now_ms) and run_id ~= retained then
      if pruned == nil then
        pruned = {}
        for k, v in pairs(runs) do pruned[k] = v end
      end
      pruned[run_id] = nil
    end
  end
  return pruned or runs
end

-- `any_active` drives the render-keepalive animation in view.lua, so
-- the engine keeps ticking until the panel is empty. Once every run
-- has completed AND its linger window has closed, the panel is
-- effectively empty (the view filter drops them) — returning false
-- here lets the engine settle. Until then we stay active.
--
-- The wallclock_tick in plugins/nefor-tui/src/main.rs marks the
-- engine dirty every 1s independent of `has_active_animations`, so
-- the linger-window countdown advances even after `any_active` flips
-- false; the next reducer dispatch (or the view-side `is_expired`
-- filter on the next paint) finalises the removal.
function M.any_active(runs, now_ms)
  for _, run in pairs(runs) do
    if run.principal == "lead" and run.completed_at_ms == nil then
      for _, node in pairs(run.nodes) do
        if node.status == "working" then return true end
      end
    elseif not is_expired(run, now_ms or 0) then return true end
  end
  return false
end

-- The sidebar and model-facing receipts deliberately share the same logical
-- hierarchy, state reduction, and active-time semantics.
M.group_of = run_projection.group_of
M.path_key = run_projection.path_key
M.member_label = run_projection.member_label
local advance_group_activity = run_projection.advance_group_activity
local build_nodes = run_projection.build_nodes
local group_elapsed_ms = run_projection.group_elapsed_ms
M.build_nodes = build_nodes

local function text(content, style, wrap)
  return tui.text { content = content, style = style, wrap = wrap or "none" }
end

local function duration_widget(elapsed, style)
  return text(fmt_elapsed_ms(elapsed), style)
end

local function name_widget(name, style)
  return tui.expanded { fit = "loose", child = text(name, style, "ellipsis") }
end

local function group_row_widget(group, depth, now_ms, selected)
  local style = selected and CURSOR_ROW_STYLE or NODE_STYLE[group.status] or STYLE.status_dim
  local n = group.display_count
  local count = n > 1 and (" (" .. n .. ")") or ""
  return tui.row { gap = 0, children = {
    text(string.rep("  ", depth) .. (GLYPHS[group.status] or "·") .. " ", style),
    duration_widget(group_elapsed_ms(group, now_ms), style),
    text(" ", style),
    name_widget(group.name, style),
    text(count, style),
  } }
end

local function run_ident(run)
  if type(run.run_name) == "string" and #run.run_name > 0 then return run.run_name end
  return run.run_id and run.run_id:sub(1, 8) or "?"
end

local function run_elapsed_ms(run, now_ms)
  local finish = run.completed_at_ms or now_ms
  return math.max(0, finish - (run.started_at_ms or finish))
end

-- Counts GROUPS (not raw actors). Duration is total workflow wall time,
-- independent of the activity-only timers on group and actor rows.
local function count_terminal(nodes)
  local done = 0
  for _, node in ipairs(nodes) do
    if TERMINAL_STATUS[node.status] then done = done + 1 end
  end
  return done
end

local function run_header_widget(row, now_ms, selected, active_turn_id)
  local run = row.run
  local style = selected and CURSOR_ROW_STYLE or STYLE.footer
  local extra = {}
  if run.rejected > 0 then extra[#extra + 1] = " ✗" .. run.rejected .. " rej" end
  if run.noops > 0 then extra[#extra + 1] = " ⊘" .. run.noops end
  return tui.row { gap = 0, children = {
    text(run.principal == "lead" and (active_turn_id and "● " or "○ ") or "MAG ", style),
    run.principal == "lead" and not active_turn_id and not run.completed_at_ms
      and text("idle", style) or duration_widget(run_elapsed_ms(run, now_ms), style),
    text(" ", style),
    name_widget(run_ident(run), style),
    text(string.format(" (%d/%d)", row.done, row.total), style),
    text(table.concat(extra), style),
  } }
end

local function actor_stale_text(node, now_ms)
  if node.status == "working" then
    local silent = now_ms - node.last_activity_ms
    if silent >= preview_state.STALE_MS then
      return "    ⚠ stale " .. fmt_elapsed_ms(silent)
    end
  end
  return nil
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
    local ta = runs[a].started_at_ms or 0
    local tb = runs[b].started_at_ms or 0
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
        local stale_text
        if #group.members == 1 then
          stale_text = actor_stale_text(group.members[1].node, now_ms)
        end
        append({ kind = "logical_node", run_id = run_id, logical_node = group, depth = depth,
          stale_text = stale_text }, stale_text ~= nil and 2 or 1)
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

function M.selected_visual_range(state, now_ms)
  local rows = M.row_model(state, now_ms)
  local cursor = M.clamp_cursor(state.sidebar_cursor, #rows)
  local row = rows[cursor]
  if row == nil then return nil, nil, cursor, rows end
  return row.visual_start, row.visual_end, cursor, rows
end

-- Clamp a stored cursor against the current row model (rows shrink when
-- runs prune). Returns 0 only for an empty model.
function M.clamp_cursor(cursor, row_count)
  local cur = cursor or 1
  if cur > row_count then cur = row_count end
  if cur < 1 then cur = math.min(1, row_count) end
  return cur
end

local function panel_children(state, now_ms)
  -- View-side filter note: row_model drops completed runs past their
  -- linger window at paint time so the panel updates on the
  -- wallclock_tick re-render even though the reducer-side `prune` only
  -- runs on a fresh dispatch. Mirrors the toast widget's
  -- defence-in-depth filter at view-time.
  local focused = state.focus == "sidebar"
  local rows = M.row_model(state, now_ms)
  local cursor = M.clamp_cursor(state.sidebar_cursor, #rows)
  local children = {}
  local first_run = true
  for i, row in ipairs(rows) do
    local on_cursor = focused and i == cursor
    if row.kind == "run_header" then
      if not first_run then
        children[#children + 1] = tui.text { content = "", wrap = "none" }
      end
      first_run = false
      children[#children + 1] = run_header_widget(row, now_ms, on_cursor, state.active_turn_id)
    elseif row.kind == "logical_node" then
      children[#children + 1] = group_row_widget(row.logical_node, row.depth, now_ms, on_cursor)
      if row.stale_text ~= nil then
        children[#children + 1] = tui.text {
          content = string.rep("  ", row.depth + 2) .. row.stale_text:match("^%s*(.*)$"),
          style   = STYLE.panel_stale,
          wrap    = "none",
        }
      end
    end
  end
  if #children == 0 then
    local recent_id = M.recent_completed(state.runs, now_ms)
    children[#children + 1] = tui.text {
      content = recent_id and "Space: inspect last completed run" or "(no active runs)",
      style   = STYLE.status_dim,
      wrap    = "word",
    }
  end
  return children
end

function M.panel(state)
  local now_ms = tui.now_ms()
  -- Focused pane treatment: the title bar switches to the bright/bold
  -- highlight vocabulary (popup_user) and carries an explicit focus
  -- marker, so an active sidebar is unmistakable at a glance. Unfocused
  -- it reads as quiet chrome (footer), exactly as before. The cursor row
  -- stays THE in-pane focus indicator (CURSOR_ROW_STYLE, focus-gated in
  -- panel_children).
  local focused = state.focus == "sidebar"
  local title_style = focused and STYLE.popup_user or STYLE.footer
  local title_text  = focused and "▌ Workflows · focused" or "Workflows"
  local children = {
    tui.text { content = title_text, style = title_style, wrap = "none" },
    tui.text { content = string.rep("─", 30), style = title_style, wrap = "none" },
  }
  for _, c in ipairs(panel_children(state, now_ms)) do
    children[#children + 1] = c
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
  if TERMINAL_STATUS[node.status] then return node end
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
function M.restore_terminal(state, rows, now_ms)
  for _, row in ipairs(rows) do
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
