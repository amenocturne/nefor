-- The workflows that ended before this session was opened again, for mag-status
-- and the sidebar. They are read from the rows an earlier engine saved. MAG
-- knows nothing of them any more, so they can be looked at but not controlled,
-- and one without a saved end is left out: nobody knows how it ended.
local graph = require("nefor.graph_protocol")
local counts = require("libs.lead-workflow.counts")
local Registry = require("libs.lead-workflow.run-registry")
local projection = require("nefor.mag_run_projection")

local M = {}

local RUN_STATUS = { completed = "completed", failed = "failed", killed = "failed" }
local SIDEBAR_STATUS = { completed = "success", failed = "failed", killed = "killed" }
local NODE_STATUS = { completed = "done", failed = "failed", killed = "killed" }

-- What the sidebar needs of them. It has no use for the actors of the nodes.
local function sidebar_rows(summaries)
  local rows = {}
  for i, summary in ipairs(summaries) do
    rows[i] = { run_id = summary.run_id, run_name = summary.run_name, nodes = summary.logical_nodes,
      status = SIDEBAR_STATUS[summary.terminal_status] }
  end
  return rows
end

function M.new()
  local open, ended, started = {}, {}, 0
  local rows_read, waiting = false, nil

  -- What to do with a saved row, by kind.
  local fold = {}

  fold[graph.execute.kind] = function(body)
    started = started + 1
    open[body.run_id] = { number = started, actors = {},
      summary = { run_id = body.run_id, run_name = body.run_name } }
  end

  fold[graph.nodes_declared.kind] = function(body, run)
    run.declared = projection.merge_declared(run.declared, body.nodes)
  end

  fold[graph.actor_spawned.kind] = function(body, run)
    run.actors[body.id] = { factory = body.factory, status = "pending" }
  end

  local function node_change(change)
    return function(body, run) Registry.observe_actor(run.actors, change, body, body.at_ms) end
  end
  fold[graph.actor_busy.kind] = node_change("busy")
  fold[graph.actor_idle.kind] = node_change("idle")
  fold[graph.run_failed.kind] = node_change("failed")
  fold[graph.actor_killed.kind] = node_change("killed")

  fold[graph.firing.kind] = function(body, run) counts.firing(run.actors, body) end
  fold[graph.arrival.kind] = function(body, run) counts.arrival(run.actors, body) end

  fold[graph.run_result.kind] = function(body, run)
    open[body.run_id] = nil
    for _, actor in pairs(run.actors) do
      if actor.status == "pending" or actor.status == "running" then actor.status = NODE_STATUS[body.status] end
    end
    -- One that failed to start has nodes that never were.
    for _, node in ipairs(run.declared or {}) do
      for _, member in ipairs(node.members) do
        if not run.actors[member] then run.declared = nil end
      end
    end
    local summary = run.summary
    summary.status, summary.terminal_status = RUN_STATUS[body.status], body.status
    summary.logical_nodes = projection.terminal_outcomes(run.declared, run.actors, body.status)
    ended[#ended + 1] = run
  end

  local history = {}

  function history.reads(kind) return fold[kind] ~= nil end

  -- The lead's own program is also a graph that MAG runs; it isn't a workflow.
  function history.read(from, body)
    if body.kind == graph.execute.kind then
      if from == "lead-workflow" then fold[body.kind](body) end
    elseif from == "mag" and open[body.run_id] then
      fold[body.kind](body, open[body.run_id])
    end
  end

  -- In the order they started.
  function history.ended()
    table.sort(ended, function(a, b) return a.number < b.number end)
    local summaries = {}
    for i, run in ipairs(ended) do summaries[i] = run.summary end
    return summaries
  end

  local function answer()
    if not (rows_read and waiting) then return end
    local receive = waiting
    waiting = nil
    receive(sidebar_rows(history.ended()))
  end

  -- Whoever draws the sidebar asks when it has read the saved rows, which can be
  -- before or after this actor has. `receive(rows)` is called once this one has too;
  -- the function returned gives up waiting for that.
  function history.when_ready(receive)
    waiting = receive
    answer()
    if waiting then return function() waiting = nil end end
  end

  function history.session_opened()
    rows_read = true
    answer()
  end

  return history
end

return M
