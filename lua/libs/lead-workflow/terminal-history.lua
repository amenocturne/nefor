-- Reconstruct only display metadata, without owning transport, controlling
-- the live run registry or saving an execution artifact.
local graph = require("nefor.graph_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local terminal_mag = require("nefor.terminal_mag")
local projection = require("nefor.mag_run_projection")
local M = {}

local dispositions = { completed = "completed", failed = "failed", killed = "failed" }

local function text(s) return type(s) == "string" and s ~= "" end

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
  local saved, staged = nil, nil
  local opening, active, adopted, accepted
  local saved_start, chunk_producer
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
    if not adopted or active.session_id ~= session_id then return out end
    for i = math.max(1, #adopted - limit + live_count + 1), #adopted do out[#out + 1] = adopted[i] end
    table.sort(out, function(a, b) return a.sequence < b.sequence end)
    for i, item in ipairs(out) do out[i] = item.summary end
    return out
  end

  local function notify_ready()
    if not waiting or not replay.same_opening(accepted, waiting.identity) then return end
    local listener = waiting
    waiting = nil
    listener.receive(accepted, terminal_mag.project(recent(accepted.session_id, 0)))
  end

  local function observe(entry, env, historical, delimiter)
    local b = env.body
    if entry.historical then
      if active then return end
      if replay.original_producer(entry, env) then
        if not saved_start or saved_start.session_id ~= b.session_id then saved = batch() end
        saved_start = { session_id = b.session_id, producer_id = b.producer_id }
      elseif saved_start then
        fold(saved, saved_start.session_id, saved_start.producer_id, entry, env)
      end
      return
    elseif delimiter == "start" then
      if replay.same_opening(opening, b) then chunk_producer = b.source_producer_id end
      return
    elseif delimiter == "end" then
      chunk_producer = nil
      return
    elseif historical then
      if staged and opening.from_import ~= true and text(chunk_producer) then
        fold(staged, opening.session_id, chunk_producer, entry, env)
      end
      return
    end
    local control = replay.bus_control(entry, env)
    if control == session.session_start.kind then
      if waiting and replay.same_opening(active, waiting.identity) then waiting = nil end
      active, adopted, accepted = b, nil, nil
      opening = b.from_resume and b or nil
      staged = opening and batch() or nil
      if opening and b.from_import == true and saved_start and saved_start.session_id == b.session_id then
        staged = saved
      end
      saved, saved_start, chunk_producer = nil, nil, nil
    elseif control == session.session_end.kind and replay.same_session(active, b) then
      if waiting and replay.same_session(waiting.identity, b) then waiting = nil end
      active, opening, staged, adopted, accepted, chunk_producer = nil, nil, nil, nil, nil, nil
    elseif control == session.transition_failed.kind and replay.aborts_opening(opening, b) then
      if waiting and replay.same_opening(waiting.identity, b) then waiting = nil end
      opening, staged, chunk_producer = nil, nil, nil
    elseif control == session.resume_ended.kind and replay.retires_opening(opening, b) then
      adopted, accepted = staged.recent, opening
      opening, staged, chunk_producer = nil, nil, nil
      notify_ready()
    end
  end

  -- One private opening can await adoption. An empty projection is ready too.
  local function when_ready(identity, receive)
    local listener = { identity = identity, receive = receive }
    waiting = listener
    notify_ready()
    if waiting == listener then
      return function()
        if waiting == listener then waiting = nil end
      end
    end
  end

  return { observe = observe, recent = recent, when_ready = when_ready }
end

return M
