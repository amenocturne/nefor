-- Reconstruct only display metadata, without owning transport, controlling
-- the live run registry or saving an execution artifact.
local graph = require("nefor.graph_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local terminal_mag = require("nefor.terminal_mag")
local projection = require("nefor.mag_run_projection")
local M = {}

local dispositions = { completed = "completed", failed = "failed", killed = "failed" }


-- What a saved run is rebuilt from.
M.folded = {
  [session.session_start.kind] = true, [graph.execute.kind] = true,
  [graph.run_started.kind] = true, [graph.run_result.kind] = true,
  [graph.run_complete.kind] = true, [graph.run_failed.kind] = true,
  [graph.nodes_declared.kind] = true, [graph.actor_spawned.kind] = true,
  [graph.actor_busy.kind] = true, [graph.actor_idle.kind] = true, [graph.actor_killed.kind] = true,
}

local function unsettled(node)
  return node.status == 'pending' or node.status == 'running' or node.status == 'idle'
end

local function settle(actors, status)
  for _, node in pairs(actors) do
    if unsettled(node) then node.status = status end
  end
end

local function batch()
  return { runs = {}, seen = {}, recent = {}, sequence = 0 }
end

function M.new(limit, dispatch_boundary)
  local saved, saved_start = batch(), nil
  local opened   -- the session's id
  local resuming -- the opening whose saved rows are not all read yet
  local adopted  -- the finished runs of the saved session, once they are
  local waiting

  local function fold(image, session_id, producer, entry, env)
    if entry.origin ~= "step" or env.type ~= "event" or not producer then return end
    local b = env.body
    local id = b.run_id
    if not terminal_mag.valid_handle(id) then return end
    if b.kind == graph.execute.kind then
      if env.from ~= "lead-workflow" or entry.target ~= "mag" or b.session_id ~= session_id
          or b.id ~= id or b.principal ~= "subagent" or not terminal_mag.text(b.run_name) or image.seen[id] then return end
      local terminal = dispatch_boundary(b.artifact)
      if not terminal then return end
      image.sequence = image.sequence + 1
      image.seen[id] = true
      image.runs[id] = { producer = producer, parent = b.parent_run_id, actors = {}, actor_count = 0,
        declarations = {}, sequence = image.sequence,
        summary = { run_id = id, run_name = b.run_name, terminal = terminal } }
      return
    end
    if env.from ~= "mag" or not replay.broadcast_step(entry) then return end
    local run = image.runs[id]
    if not run or run.producer ~= producer then return end
    local summary = run.summary
    if b.kind == graph.run_started.kind then
      if not run.started and b.session_id == session_id and b.run_name == summary.run_name
          and b.parent_run_id == run.parent and b.principal == 'subagent' then
        run.started = true
        if terminal_mag.text(b.scope) and b.observation_seq == 1 then
          run.scope, run.observation_seq = b.scope, 1
        end
      end
      return
    end
    if not run.started or (b.scope ~= nil and b.scope ~= run.scope)
        or (b.session_id ~= nil and b.session_id ~= session_id) then return end
    if b.kind == graph.run_result.kind then
      if b.in_reply_to ~= id or not dispositions[b.status] then return end
      summary.status = dispositions[b.status]
      summary.terminal_status = b.status
      settle(run.actors, b.status == 'completed' and 'done' or b.status)
      for _, descriptor in ipairs(run.declarations or {}) do
        for _, member in ipairs(descriptor.members) do
          if not run.actors[member] then run.declarations = nil end
        end
      end
      summary.logical_nodes = projection.terminal_outcomes(run.declarations, run.actors, b.status)
      local recent = image.recent
      recent[#recent + 1] = { sequence = run.sequence, summary = summary }
      if #recent > limit then table.remove(recent, 1) end
      image.runs[id] = nil
      return
    end
    -- Observer events use the accepted start's run_id as their scope (they
    -- do not carry the scope token). The sequence is local to that run.
    local seq = b.observation_seq
    if not run.scope or type(seq) ~= 'number' or seq % 1 ~= 0 or seq <= run.observation_seq then return end
    run.observation_seq = seq
    if b.kind == graph.run_complete.kind or b.kind == graph.run_failed.kind then
      run.settled = true
      settle(run.actors, b.kind == graph.run_complete.kind and 'done' or 'failed')
    elseif b.kind == graph.nodes_declared.kind then
      if not run.settled and run.declarations then
        run.declarations = terminal_mag.declare(run.declarations, b.nodes, run.actors)
      end
    elseif run.declarations and terminal_mag.text(b.id) then
      local actor = run.actors[b.id]
      if b.kind == graph.actor_spawned.kind and not actor and not run.settled then
        if run.actor_count == terminal_mag.actor_limit then run.declarations = nil; return end
        run.actor_count = run.actor_count + 1
        run.actors[b.id] = { status = 'pending' }
      elseif actor then
        if b.kind == graph.actor_busy.kind and not run.settled and actor.status ~= 'killed' then
          actor.status = 'running'
        elseif b.kind == graph.actor_idle.kind and actor.status == 'running' then
          actor.status = 'idle'
        elseif b.kind == graph.actor_killed.kind and unsettled(actor) then
          if b.reason == 'run_complete' then actor.status = 'done'
          elseif b.reason == 'run_failed' then actor.status = 'failed'
          else actor.status = 'killed' end
        end
      end
    end
  end

  -- Retention is in terminal arrival order; display is in dispatch order.
  -- New live terminal runs displace the oldest restored rows first.
  local function recent(session_id, live_count)
    local out = {}
    if not adopted or opened ~= session_id then return out end
    for i = math.max(1, #adopted - limit + live_count + 1), #adopted do out[#out + 1] = adopted[i] end
    table.sort(out, function(a, b) return a.sequence < b.sequence end)
    for i, item in ipairs(out) do out[i] = item.summary end
    return out
  end

  local function notify_ready()
    if not waiting or not adopted then return end
    local receive = waiting
    waiting = nil
    receive(terminal_mag.project(recent(opened, 0)))
  end

  local function observe(entry, env)
    local b = env.body
    if entry.historical then
      if replay.original_producer(entry, env) then
        if saved_start and saved_start.session_id ~= b.session_id then return end -- A file holds one session.
        saved_start = { session_id = b.session_id, producer_id = b.producer_id }
      elseif saved_start then
        fold(saved, saved_start.session_id, saved_start.producer_id, entry, env)
      end
      return
    end
    local control = replay.bus_control(entry, env)
    if control == session.session_start.kind then
      if opened and not resuming then return end -- The session is open.
      opened, resuming = b.session_id, b.resume_id
    elseif control == session.resume_ended.kind and resuming and b.resume_id == resuming then
      adopted, resuming = saved.recent, nil
      notify_ready()
    end
  end

  -- Calls `receive` with the finished runs once they are read, even if there are
  -- none. Returns what cancels that, unless it has happened already.
  local function when_ready(receive)
    waiting = receive
    notify_ready()
    if waiting then return function() waiting = nil end end
  end

  return { observe = observe, recent = recent, when_ready = when_ready }
end

return M
