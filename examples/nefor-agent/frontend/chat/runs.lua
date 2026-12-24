-- The workflows the chat knows of, in `state.runs` by run id. MAG reports every run, the
-- lead's own included, as `mag.*` messages; the functions here keep a record of each run and
-- of its actors. run_panel.lua draws the sidebar from these records, and the inspector
-- adds what each actor received, produced and called (inspector_state.lua), so the two
-- cannot disagree.
--
-- An actor (`run.nodes[actor_id]`) is pending when spawned, idle when ready and between
-- activations, working during one, and then done, failed or killed. An end is final: the
-- teardown that follows a finished run changes neither status nor times.
local projection = require("nefor.mag_run_projection")
local common = require("frontend.chat.common")
local with = common.with

-- How long a finished run stays in the sidebar, so that the person sees how it ended.
local M = { LINGER_MS = 2000 }

-- === Which runs are there ===

-- Whether it is finished and no longer in the sidebar.
function M.has_left(run, now_ms)
  return run.completed_at_ms ~= nil and now_ms - run.completed_at_ms > M.LINGER_MS
end

local function ended_later(run, other)
  if run.completed_at_ms ~= other.completed_at_ms then return run.completed_at_ms > other.completed_at_ms end
  return run.run_id > other.run_id
end

-- The id of the run that left the sidebar last. Its record stays, so that it can still be
-- inspected, until another run takes its place.
function M.last_finished(runs, now_ms)
  local last
  for _, run in pairs(runs) do
    if M.has_left(run, now_ms) and (not last or ended_later(run, last)) then last = run end
  end
  return last and last.run_id
end

-- The runs without those nobody can look at any more.
function M.prune(runs, now_ms)
  local kept, last, dropped = {}, M.last_finished(runs, now_ms), false
  for run_id, run in pairs(runs) do
    if run_id == last or not M.has_left(run, now_ms) then kept[run_id] = run else dropped = true end
  end
  return dropped and kept or runs
end

local function is_working(run)
  for _, node in pairs(run.nodes) do
    if node.status == "working" then return true end
  end
  return false
end

-- Whether the sidebar shows a time that goes on, so that it has to be drawn again. The
-- lead's run lasts the whole session and counts only while it works.
function M.any_active(runs, now_ms)
  for _, run in pairs(runs) do
    if run.principal == "lead" and not run.completed_at_ms then
      if is_working(run) then return true end
    elseif not M.has_left(run, now_ms) then
      return true
    end
  end
  return false
end

function M.title(run)
  if (run.run_name or "") ~= "" then return run.run_name end
  return run.run_id:sub(1, 8)
end

-- === Changing a record ===

-- `change` returns the fields to replace, or nothing to leave the run as it is.
function M.update(state, run_id, change)
  local run = state.runs[run_id]
  local changes = run and change(run)
  if not changes then return state end
  return with(state, { runs = with(state.runs, { [run_id] = with(run, changes) }) })
end

local function add(state, run)
  if state.runs[run.run_id] then return state end
  local empty = {
    nodes = {}, logical_nodes = {}, unfolded = {}, rejected = 0, noops = 0,
    arrivals = {}, firings = {}, capabilities = {}, activity_seq = 0,
  }
  return with(state, { runs = with(state.runs, { [run.run_id] = with(empty, run) }) })
end

local function with_nodes(run, changed, now_ms)
  local nodes = with(run.nodes, changed)
  return { nodes = nodes, group_activity = projection.advance_group_activity(run, nodes, now_ms) }
end

local function update_node(state, msg, now_ms, change)
  return M.update(state, msg.run_id, function(run)
    local node = run.nodes[msg.id]
    local changes = node and change(node)
    if not changes then return nil end
    changes.last_activity_ms = now_ms
    return with_nodes(run, { [msg.id] = with(node, changes) }, now_ms)
  end)
end

-- === What MAG reports ===

function M.run_started(state, msg, now_ms)
  return add(state, {
    run_id = msg.run_id, run_name = msg.run_name, principal = msg.principal, started_at_ms = now_ms,
  })
end

-- Runs of a reopened session, known only by how their nodes ended.
function M.saved(state, msg, now_ms)
  for _, row in ipairs(msg.runs) do
    state = add(state, {
      run_id = row.run_id, run_name = row.run_name, principal = "subagent",
      started_at_ms = now_ms, completed_at_ms = now_ms, status = row.status,
      terminal_logical_nodes = row.nodes,
    })
  end
  return state
end

function M.nodes_declared(state, msg)
  return M.update(state, msg.run_id, function(run)
    return { logical_nodes = projection.merge_declared(run.logical_nodes, msg.nodes) }
  end)
end

function M.actor_spawned(state, msg, now_ms)
  return M.update(state, msg.run_id, function(run)
    local place = 1 -- in the order they were spawned, for runs that declare no nodes
    for _ in pairs(run.nodes) do place = place + 1 end
    local spec = msg.spec or {}
    local node = run.nodes[msg.id] or {
      seq = place, factory = msg.factory, params = spec.params or {},
      output_type = spec.semantic_type or spec.output_type,
      streams = {}, inputs = {}, outputs = {},
    }
    return { nodes = with(run.nodes, {
      [msg.id] = with(node, { status = "pending", last_activity_ms = now_ms }),
    }) }
  end)
end

function M.actor_ready(state, msg, now_ms)
  return update_node(state, msg, now_ms, function() return { status = "idle" } end)
end

-- An activation starts. `started_at_ms` keeps the first one.
function M.actor_busy(state, msg, now_ms)
  return update_node(state, msg, now_ms, function(node)
    return {
      status = "working",
      started_at_ms = node.started_at_ms or now_ms,
      settled_at_ms = common.NONE,
      activation_started_at_ms = node.status == "working" and node.activation_started_at_ms or now_ms,
    }
  end)
end

function M.actor_idle(state, msg, now_ms)
  return update_node(state, msg, now_ms, function(node)
    return node.status == "working" and { status = "idle", settled_at_ms = now_ms } or nil
  end)
end

function M.modification_rejected(state, msg)
  return M.update(state, msg.run_id, function(run) return { rejected = run.rejected + 1 } end)
end

function M.modification_noop(state, msg)
  return M.update(state, msg.run_id, function(run) return { noops = run.noops + 1 } end)
end

-- === How it ends ===

local ENDED = { done = true, failed = true, killed = true }

local function ended(node, status, now_ms)
  if ENDED[node.status] then return node end
  return with(node, {
    status = status,
    finished_at_ms = now_ms,
    settled_at_ms = node.settled_at_ms or (node.status == "working" and now_ms or nil),
  })
end

-- The reasons for a kill that end the whole run, and what its actors then show. Any other
-- kill changes a run that goes on. "run_complete" follows mag.run_complete, which has ended
-- the run already. Killing a run outright has no message of its own, so the first actor that
-- dies ends the run.
local TEARDOWN_STATUS = { run_complete = "done", run_failed = "failed", killed = "killed" }

function M.actor_killed(state, msg, now_ms)
  local teardown = TEARDOWN_STATUS[msg.reason]
  return M.update(state, msg.run_id, function(run)
    local node = run.nodes[msg.id]
    if not node then return nil end
    local changes = with_nodes(run, { [msg.id] = ended(node, teardown or "killed", now_ms) }, now_ms)
    if teardown and msg.reason ~= "run_complete" then
      changes.completed_at_ms = run.completed_at_ms or now_ms
      changes.status = run.status or teardown
    end
    return changes
  end)
end

-- No message ends the actors one by one, so the end of a run ends those still alive.
local function run_ended(state, msg, now_ms, status, node_status, failure)
  return M.update(state, msg.run_id, function(run)
    local nodes = {}
    for id, node in pairs(run.nodes) do nodes[id] = ended(node, node_status, now_ms) end
    return with(with_nodes(run, nodes, now_ms), {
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

-- === In the sidebar ===

function M.toggle_fold(state, run_id, key)
  return M.update(state, run_id, function(run)
    return { unfolded = with(run.unfolded, { [key] = not run.unfolded[key] or common.NONE }) }
  end)
end

return M
