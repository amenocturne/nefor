-- The workflows that ended before this session was opened again, for mag-status
-- and the sidebar. They are read from the rows an earlier engine saved. MAG
-- knows nothing of them any more, so they can be looked at but not controlled,
-- and one without a saved end is left out: nobody knows how it ended.
local graph = require("nefor.graph_protocol")
local projection = require("nefor.mag_run_projection")
local terminal_mag = require("nefor.terminal_mag")

local M = {}

local RUN_STATUS = { completed = "completed", failed = "failed", killed = "failed" }
local NODE_STATUS = { completed = "done", failed = "failed", killed = "killed" }
-- MAG ends every node with its workflow. These two reasons say only that.
local ENDED_WITH_RUN = { run_complete = true, run_failed = true }

function M.new(limit)
  local open, ended, started = {}, {}, 0
  local rows_read, waiting = false, nil

  -- What to do with a saved row, by kind.
  local fold = {}

  fold[graph.execute.kind] = function(body)
    started = started + 1
    open[body.run_id] = { number = started, declared = {}, actors = {},
      summary = { run_id = body.run_id, run_name = body.run_name, terminal = "result" } }
  end

  -- A tree that is too large to show is left out whole.
  fold[graph.nodes_declared.kind] = function(body, run)
    run.declared = run.declared and terminal_mag.declare(run.declared, body.nodes, run.actors)
  end

  fold[graph.actor_spawned.kind] = function(body, run)
    run.actors[body.id] = {}
  end

  fold[graph.actor_killed.kind] = function(body, run)
    if run.actors[body.id] and not ENDED_WITH_RUN[body.reason] then run.actors[body.id].status = "killed" end
  end

  fold[graph.run_result.kind] = function(body, run)
    open[body.run_id] = nil
    for _, actor in pairs(run.actors) do actor.status = actor.status or NODE_STATUS[body.status] end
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
    if #ended > limit then table.remove(ended, 1) end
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

  -- In the order they started. Workflows that ended since then, `newer` of
  -- them, take the places of the oldest.
  function history.recent(newer)
    local list = table.move(ended, math.max(1, #ended - limit + newer + 1), #ended, 1, {})
    table.sort(list, function(a, b) return a.number < b.number end)
    for i, run in ipairs(list) do list[i] = run.summary end
    return list
  end

  local function answer()
    if not (rows_read and waiting) then return end
    local receive = waiting
    waiting = nil
    receive(terminal_mag.project(history.recent(0)))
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
