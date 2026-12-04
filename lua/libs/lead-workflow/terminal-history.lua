-- Reconstruct only display metadata. This fold has no output channel or
-- connection to the run registry, and never saves an execution artifact.
local graph = require("nefor.graph_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local terminal_mag = require("nefor.terminal_mag")
local M = {}

local dispositions = { completed = "completed", failed = "failed", killed = "failed" }

local function text(s) return type(s) == "string" and s ~= "" end

local function batch()
  return { runs = {}, seen = {}, recent = {}, sequence = 0 }
end

function M.new(limit, valid_handle, dispatch_nodes)
  local saved, staged = nil, nil
  local opening, active, adopted, accepted
  local saved_start, chunk_producer

  local function fold(image, session_id, producer, entry, env)
    if entry.origin ~= "step" or env.type ~= "event" or not producer then return end
    local b = env.body
    local id = b.run_id
    if not valid_handle(id) then return end
    if b.kind == graph.execute.kind then
      if env.from ~= "lead-workflow" or entry.target ~= "mag" or b.session_id ~= session_id
          or b.id ~= id or b.principal ~= "subagent" or not text(b.run_name) or image.seen[id] then return end
      local nodes, terminal = dispatch_nodes(b.artifact)
      if not terminal then return end
      local by_id = {}
      for _, node in ipairs(nodes) do by_id[node.id] = node end
      image.sequence = image.sequence + 1
      image.seen[id] = true
      image.runs[id] = { producer = producer, parent = b.parent_run_id, by_id = by_id,
        sequence = image.sequence, summary = { run_id = id, run_name = b.run_name, terminal = terminal, nodes = nodes } }
      return
    end
    if env.from ~= "mag" or not replay.broadcast_step(entry) then return end
    local run = image.runs[id]
    if not run or run.producer ~= producer then return end
    local summary = run.summary
    if b.kind == graph.run_started.kind then
      if not run.started and b.session_id == session_id and b.run_name == summary.run_name
          and b.parent_run_id == run.parent and b.principal == "subagent" then run.started = true end
    elseif not run.started then
      return
    elseif b.kind == graph.run_result.kind and b.in_reply_to == id and dispositions[b.status] then
      summary.status = dispositions[b.status]
      summary.terminal_status = b.status
      local unresolved = b.status == "completed" and "done" or (b.status == "killed" and "killed" or "error")
      for _, node in ipairs(summary.nodes) do
        if node.status == "pending" or node.status == "running" then node.status = unresolved end
      end
      local recent = image.recent
      recent[#recent + 1] = { sequence = run.sequence, summary = summary }
      if #recent > limit then table.remove(recent, 1) end
      image.runs[id] = nil
    elseif b.kind == graph.run_complete.kind then
      for _, node in ipairs(summary.nodes) do
        if node.status == "pending" or node.status == "running" then node.status = "done" end
      end
    elseif b.kind == graph.actor_spawned.kind or b.kind == graph.actor_ready.kind
        or b.kind == graph.actor_busy.kind or b.kind == graph.actor_idle.kind or b.kind == graph.actor_killed.kind then
      if not text(b.id) then return end
      local node = run.by_id[b.id]
      if not node then
        if b.kind ~= graph.actor_spawned.kind then return end
        node = { id = b.id, status = "pending" }
        run.by_id[b.id] = node
        summary.nodes[#summary.nodes + 1] = node
      end
      if b.kind == graph.actor_busy.kind then node.status = "running"
      elseif b.kind == graph.actor_idle.kind then node.status = "done"
      elseif b.kind == graph.actor_ready.kind then node.status = "pending"
      elseif b.kind == graph.actor_killed.kind then
        if b.reason ~= "run_complete" then node.status = "killed"
        elseif node.status == "pending" or node.status == "running" then node.status = "done" end
      end
    end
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
      active, adopted, accepted = b, nil, nil
      opening = b.from_resume and b or nil
      staged = opening and batch() or nil
      if opening and b.from_import == true and saved_start and saved_start.session_id == b.session_id then
        staged = saved
      end
      saved, saved_start, chunk_producer = nil, nil, nil
    elseif control == session.session_end.kind and replay.same_session(active, b) then
      active, opening, staged, adopted, accepted, chunk_producer = nil, nil, nil, nil, nil, nil
    elseif control == session.transition_failed.kind and replay.aborts_opening(opening, b) then
      opening, staged, chunk_producer = nil, nil, nil
    elseif control == session.resume_ended.kind and replay.retires_opening(opening, b) then
      adopted, accepted = staged.recent, opening
      opening, staged, chunk_producer = nil, nil, nil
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

  local function for_opening(identity)
    if replay.same_opening(accepted, identity) then
      return terminal_mag.project(recent(identity.session_id, 0))
    end
  end

  return { observe = observe, recent = recent, for_opening = for_opening }
end

return M
