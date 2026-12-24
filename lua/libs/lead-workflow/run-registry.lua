-- The workflows started in this session: who started each, what its nodes are
-- doing, and how it ended. It answers what mag-status and mag-terminate ask,
-- and publishes nothing.
--
--   queued ──► running ──► completed, failed
--     │  └──► terminating ──► completed, failed     someone asked it to stop
--     └──► rejected                                 MAG refused to start it
--   any of the open ones ──► unknown                MAG is gone
--
-- A workflow that was stopped ends as `failed` too. Ended workflows are kept
-- up to `limit`. Of older ones only the id stays, so that a question about
-- one says that it is too old and not that there never was one.
local projection = require("nefor.mag_run_projection")
local valid_handle = require("nefor.terminal_mag").valid_handle

local M = {}
M.__index = M

function M.new(limit)
  return setmetatable({
    limit = limit,
    runs = {},    -- every one that is kept, by id
    open = {},    -- those that haven't ended, by id
    ended = {},   -- those that have, in that order
    expired = {}, -- the ids of those no longer kept
    started = 0,
  }, M)
end

local function add_node(run, id, factory)
  run.nodes[id] = { id = id, factory = factory, status = "pending" }
  run.node_order[#run.node_order + 1] = id
end

-- `run` comes with its `run_id`, `run_name`, `caller` and `logical_nodes`, the
-- tree the program declares. Its nodes are known before MAG starts them; those a
-- template makes, which have no `id` yet, appear while it runs.
function M:add(run, nodes)
  self.started = self.started + 1
  run.number = self.started
  run.status = "queued"
  run.dispatched_at = nefor.engine.now()
  run.updated_at = run.dispatched_at
  run.nodes, run.node_order = {}, {}
  run.mag_time = 0 -- MAG's clock, by which its nodes' work is measured
  for _, node in ipairs(nodes) do
    if node.id then add_node(run, node.id, node.factory) end
  end
  self.runs[run.run_id], self.open[run.run_id] = run, run
  return run
end

function M:get(run_id) return self.runs[run_id] end

local function in_order(runs)
  local list = {}
  for _, run in pairs(runs) do list[#list + 1] = run end
  table.sort(list, function(a, b) return a.number < b.number end)
  return list
end

function M:open_runs() return in_order(self.open) end

-- === What MAG reports while a workflow runs ===

function M:mark_running(run)
  if run.status ~= "queued" then return end
  run.status = "running"
  run.updated_at = nefor.engine.now()
end

function M:add_declared(run, nodes)
  run.logical_nodes = projection.merge_declared(run.logical_nodes, nodes)
end

local function unsettled(node) return node.status == "pending" or node.status == "running" end

local function settle(node, status, now)
  node.status = status
  node.completed_at = node.completed_at or now
  node.settled_at_ms = now
  node.activation_started_at_ms = nil
end

local node_changes = {}

function node_changes.spawned(run, _, body)
  if not run.nodes[body.id] then add_node(run, body.id, body.factory) end
end

function node_changes.busy(_, node, _, now)
  node.status = "running"
  node.started_at = node.started_at or now
  node.activation_started_at_ms = node.activation_started_at_ms or now
end

-- It has done what it was asked, and may be asked again.
function node_changes.idle(_, node, _, now)
  if unsettled(node) then settle(node, "done", now) end
end

-- MAG ends all nodes of a workflow before it says how the workflow ended. Those
-- of one that completed are done. Of one that failed or was killed we note first
-- which parts were at work: that is where it went wrong.
function node_changes.killed(run, node, body, now)
  if body.reason == "run_failed" or body.reason == "killed" then
    run.active_at_terminal = run.active_at_terminal or projection.active_groups(run, run.nodes)
  end
  if body.reason ~= "run_complete" then
    node.status = "killed"
    node.completed_at = node.completed_at or now
  elseif unsettled(node) then settle(node, "done", now) end
end

function M:node_changed(run, change, body)
  local node, now = run.nodes[body.id], run.mag_time
  if not node and change ~= "spawned" then return end
  node_changes[change](run, node, body, now)
  run.updated_at = nefor.engine.now()
  run.group_activity = projection.advance_group_activity(run, run.nodes, now)
end

-- === How a workflow ends ===

-- Someone asked it to stop. Only the first reason counts.
function M:stopping(run, reason)
  if run.stopped_for then return end
  run.stopped_for = reason
  run.status = "terminating"
  run.updated_at = nefor.engine.now()
end

function M:close(run, status, problem)
  run.status, run.error = status, problem
  run.updated_at = nefor.engine.now()
  self.open[run.run_id] = nil
  self.ended[#self.ended + 1] = run
  if #self.ended > self.limit then
    local oldest = table.remove(self.ended, 1)
    self.runs[oldest.run_id], self.expired[oldest.run_id] = nil, true
  end
end

-- What the nodes did, once the workflow has closed: each one's work with how
-- long it took, and what still ran when it failed.
function M:final_tree(run, node_status)
  local now = run.mag_time
  for _, node in pairs(run.nodes) do
    if unsettled(node) then
      settle(node, node_status, now)
      node.error = run.error
    end
  end
  run.group_activity = projection.advance_group_activity(run, run.nodes, now)
  return projection.format_tree(run, now, true)
end

-- === What an agent may know and stop ===

local function refusal(code, text) return { code = code, message = "MAG run[" .. code .. "]: " .. text } end
local function denial(code, text)
  return { code = code, message = "run-control[" .. code .. "]: " .. text, denied = true }
end

-- An agent of a workflow is a worker. It reaches the workflows it started. The
-- lead and the config reach all of them. Two workflows made from one program have
-- workers of the same name, so the name alone doesn't say who it is.
local function is_worker(caller) return caller.principal == "subagent" end
local function started_by(run, caller)
  return run.caller.run_id == caller.run_id and run.caller.actor_id == caller.actor_id
end

-- The workflow `caller` names, or nil and why not.
function M:find(run_id, caller)
  if is_worker(caller) and caller.run_id == run_id then
    return nil, denial("run_control_self", "an agent cannot control its owning run")
  end
  if not valid_handle(run_id) then
    return nil, refusal("run_malformed", "run_id must be a non-empty opaque MAG run handle")
  end
  local run = self.runs[run_id]
  if not run and self.expired[run_id] then
    return nil, refusal("run_expired", "the retained terminal outcome has expired; dispatch a new run")
  elseif not run then
    return nil, refusal("run_unknown", "no lead-dispatched run is known for this handle")
  elseif is_worker(caller) and not started_by(run, caller) then
    return nil, denial("run_control_unauthorized",
      "non-root agents may control only detached runs they directly dispatched")
  end
  return run
end

-- Those `caller` reaches, in the order they started: the open and the ended.
function M:reachable(caller)
  local open, ended = {}, {}
  for _, run in ipairs(in_order(self.runs)) do
    if not is_worker(caller) or started_by(run, caller) then
      local list = self.open[run.run_id] and open or ended
      list[#list + 1] = M.summary(run)
    end
  end
  return open, ended
end

function M.node_summaries(run)
  local list = {}
  for i, id in ipairs(run.node_order) do
    local node = run.nodes[id]
    list[i] = { id = id, role = node.factory, reasoner = node.factory, status = node.status,
      started_at = node.started_at, completed_at = node.completed_at, error = node.error }
  end
  return list
end

function M.summary(run)
  return {
    run_id = run.run_id, run_name = run.run_name, invocation_label = run.invocation_label,
    status = run.status, error = run.error, terminal = "result",
    dispatched_at = run.dispatched_at, updated_at = run.updated_at,
    nodes = M.node_summaries(run),
  }
end

return M
